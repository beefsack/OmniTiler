//! GN4 native-dynamic-roster regressions: host-owned dynamic rosters
//! adopt observed additions/prunes truthfully, mint no automatic
//! trailing spare or native create/remove desire, keep live empty
//! natives navigable until complete-evidence disappearance, and
//! refuse unbacked trailing select/send at command scope. Static
//! (false) engines keep the ordinary lifecycle.
//!
//! The typed validator is `native_dynamic_roster_valid`.

use crate::connection::{
    HandshakeRequest, HostCapabilities, NativeSelectorScope, ProtocolKind, RawSettingValue,
};
use crate::directional::WindowSubject;
use crate::directional::{OutputId, WindowId};
use crate::world_engine::{SelectionResolution, WorldEngine, WorldOutcome};
use crate::world_report::{
    BatchDisposition, CommandDisposition, CommandRejectKind, FocusRequestCause, HeldWindowRow,
    NativeObservation, NativeOccupancy, NativeWorkspaceFact, RowDiagnosticKind, SendSource,
    TransferKind, WindowFact, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, fact, report_full, screen,
};

fn gn4_engine(scope: NativeSelectorScope) -> WorldEngine {
    // AllOutputs coerces to Shared workspace mode in settings apply, so
    // the explicit shared token keeps the helper honest; PrimaryOnly
    // keeps its per-output-local mode.
    let mode = match scope {
        NativeSelectorScope::AllOutputs => "shared",
        NativeSelectorScope::PerOutput | NativeSelectorScope::PrimaryOnly => "per-output-local",
    };
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            native_selector_scope: scope,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![("mode".to_owned(), RawSettingValue::String(mode.to_owned()))],
    )
    .expect("generation")
}

fn static_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("per-output-local".to_owned()),
        )],
    )
    .expect("generation")
}

fn host_fact(window: &str, output: &str, native: &str, x: i32) -> WindowFact {
    let mut row = fact(window, output, x);
    row.suppression_available = Some(true);
    row.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
    row
}

fn obs(output: &str, order: &[&str], current: &str) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: order
            .iter()
            .map(|native| NativeOccupancy {
                native: (*native).to_owned(),
                count: Some(0),
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

/// One-output boot: one window on native-2 of [native-1, native-2],
/// native-1 current (so the empty spare row is unshown but live).
fn boot() -> WorldReportV4 {
    let mut report = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![host_fact("win-a", "out-a", "native-2", 8)],
        vec![],
        "win-a",
        None,
        None,
    );
    report.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
    report
}

fn report_at(base: &WorldReportV4, seq: u64) -> WorldReportV4 {
    let mut report = base.clone();
    report.observation_seq = seq;
    report.request_seq = seq;
    report.request_id = format!("req-{seq}");
    report.command_seq = None;
    report.command = None;
    report
}

fn command_at(base: &WorldReportV4, seq: u64, command: WorldCommand) -> WorldReportV4 {
    let mut report = report_at(base, seq);
    report.command_seq = Some(seq);
    report.command = Some(command);
    report
}

/// Both natives occupied (window moved to native-1): trailing path has
/// no reusable spare.
fn occupied_boot() -> WorldReportV4 {
    let mut report = boot();
    report.windows = vec![
        host_fact("win-a", "out-a", "native-1", 8),
        host_fact("win-b", "out-a", "native-2", 60),
    ];
    report.focused_global = "win-a".to_owned();
    report
}

fn ring_ids(reply: &WorldReplyV4, output: &str) -> Vec<String> {
    reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output)
        .map(|row| row.id.clone())
        .collect()
}

fn refusal(settlements: &[BatchDisposition], seq: u64) -> Option<CommandRejectKind> {
    match settlements
        .iter()
        .find(|entry| entry.seq == seq)
        .map(|entry| &entry.disposition)
    {
        Some(CommandDisposition::Refused(kind)) => Some(*kind),
        _ => None,
    }
}

fn view(reply: &WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
}

fn window_workspace(reply: &WorldReplyV4, window: &str) -> Option<String> {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .map(|row| row.workspace.clone())
}

fn member_home(engine: &WorldEngine, window: &str) -> Option<(String, String)> {
    engine
        .world
        .workspace
        .members
        .get(&WindowId(window.to_owned()))
        .map(|state| (state.home.output.0.clone(), state.home.workspace.0.clone()))
}

fn staged_home(engine: &WorldEngine, window: &str) -> Option<(String, String)> {
    engine
        .world
        .staged
        .homing
        .get(&WindowId(window.to_owned()))
        .map(|key| (key.output.0.clone(), key.workspace.0.clone()))
}

#[test]
fn gn4_validator_matrix() {
    let base = HostCapabilities {
        host_owned: true,
        native_dynamic_roster: true,
        native_selector_scope: NativeSelectorScope::AllOutputs,
        ..HostCapabilities::default()
    };
    assert!(
        base.native_dynamic_roster_valid(),
        "all-outputs host-owned accepts"
    );
    let primary = HostCapabilities {
        native_selector_scope: NativeSelectorScope::PrimaryOnly,
        ..base.clone()
    };
    assert!(
        primary.native_dynamic_roster_valid(),
        "primary-only host-owned accepts"
    );
    let per_output = HostCapabilities {
        native_selector_scope: NativeSelectorScope::PerOutput,
        ..base.clone()
    };
    assert!(
        !per_output.native_dynamic_roster_valid(),
        "per-output rejects"
    );
    let unowned = HostCapabilities {
        host_owned: false,
        ..base.clone()
    };
    assert!(
        !unowned.native_dynamic_roster_valid(),
        "not host-owned rejects"
    );
    let shared_per_output = HostCapabilities {
        native_selector_scope: NativeSelectorScope::PerOutput,
        shared_native_roster: true,
        ..base.clone()
    };
    assert!(
        !shared_per_output.native_dynamic_roster_valid(),
        "shared roster with per-output rejects"
    );
    let shared_all = HostCapabilities {
        shared_native_roster: true,
        ..base.clone()
    };
    assert!(
        shared_all.native_dynamic_roster_valid(),
        "shared roster with an approved scope accepts"
    );
    let disabled = HostCapabilities {
        native_dynamic_roster: false,
        native_selector_scope: NativeSelectorScope::PerOutput,
        ..HostCapabilities::default()
    };
    assert!(
        disabled.native_dynamic_roster_valid(),
        "false always accepts"
    );
}

fn handshake_req(caps: HostCapabilities) -> HandshakeRequest {
    HandshakeRequest {
        adapter: "adapter-1".to_owned(),
        request: "test-handshake".to_owned(),
        application_identity: crate::connection::ApplicationIdentity {
            app_id: None,
            executable: Some("test-own-executable".to_owned()),
            process_id: Some("test-own-pid".to_owned()),
        },
        capabilities: caps,
    }
}

#[test]
fn gn4_typed_handshake_rejects_invalid_combos() {
    let invalid = [
        HostCapabilities {
            host_owned: false,
            native_dynamic_roster: true,
            native_selector_scope: NativeSelectorScope::AllOutputs,
            ..HostCapabilities::default()
        },
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            native_selector_scope: NativeSelectorScope::PerOutput,
            ..HostCapabilities::default()
        },
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            native_selector_scope: NativeSelectorScope::PerOutput,
            shared_native_roster: true,
            ..HostCapabilities::default()
        },
    ];
    for caps in invalid {
        let mut engine = WorldEngine::new("gen-1").expect("engine");
        let reply = engine.handshake(&handshake_req(caps));
        assert!(!reply.ready);
        assert_eq!(reply.kind, Some(ProtocolKind::Malformed));
        assert!(reply.generation.is_none(), "refusal mints no generation");
    }
    let valid = HostCapabilities {
        host_owned: true,
        native_dynamic_roster: true,
        native_selector_scope: NativeSelectorScope::PrimaryOnly,
        ..HostCapabilities::default()
    };
    let mut engine = WorldEngine::new("gen-1").expect("engine");
    let reply = engine.handshake(&handshake_req(valid));
    assert_eq!(reply.kind, None);
    assert!(reply.generation.is_some());
}

#[test]
fn gn4_unbacked_trailing_select_and_send_refuse_both_scopes() {
    for scope in [
        NativeSelectorScope::AllOutputs,
        NativeSelectorScope::PrimaryOnly,
    ] {
        let mut engine = gn4_engine(scope);
        let base = occupied_boot();
        let boot_reply = accepted(&mut engine, &base);
        let before = ring_ids(&boot_reply, "out-a");
        assert_eq!(
            before.len(),
            2,
            "both observed natives adopted, no spare minted"
        );
        assert!(
            boot_reply.native_creations.is_empty(),
            "no creation desire under GN4"
        );

        let preview = engine.preview_selection(&WorldCommand::SelectTrailing {
            output: Some(OutputId("out-a".to_owned())),
        });
        assert!(
            matches!(preview, SelectionResolution::Unknown { .. }),
            "preview aligns with dispatch for unbacked trailing"
        );

        let mut report = command_at(
            &base,
            2,
            WorldCommand::SelectTrailing {
                output: Some(OutputId("out-a".to_owned())),
            },
        );
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 2),
            Some(CommandRejectKind::SelectionUnknown),
            "unbacked trailing select refuses selection-unknown"
        );
        assert_eq!(ring_ids(&reply, "out-a"), before, "no row minted");
        assert!(reply.transfers.is_empty(), "no flight retained");

        let send = WorldCommand::SendNumbered {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            source: SendSource::Explicit(OutputId("out-a".to_owned())),
            index: 0,
            follow: false,
        };
        report = command_at(&base, 3, send);
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 3),
            Some(CommandRejectKind::SendTargetUnknown),
            "unbacked SendNumbered(0) refuses send-target-unknown"
        );
        assert_eq!(ring_ids(&reply, "out-a"), before);
        assert!(reply.transfers.is_empty());
        assert!(reply.native_creations.is_empty());
        let _ = &mut report;
    }
}

#[test]
fn gn4_backed_spare_reuse_and_false_contrast() {
    for scope in [
        NativeSelectorScope::AllOutputs,
        NativeSelectorScope::PrimaryOnly,
    ] {
        let mut engine = gn4_engine(scope);
        let base = boot();
        let boot_reply = accepted(&mut engine, &base);
        // native-1 (empty, current) + native-2 (occupied). Trailing
        // reuses the last row only when it is the empty spare; here the
        // last row is occupied, so instead select the numbered empty
        // row to prove live natives stay navigable.
        let ring = ring_ids(&boot_reply, "out-a");
        assert_eq!(ring.len(), 2);
        let report = command_at(
            &base,
            2,
            WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(ring[0].clone()),
            },
        );
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 2),
            None,
            "live empty native stays selectable"
        );
        assert_eq!(view(&reply, "out-a").as_deref(), Some(ring[0].as_str()));
    }

    // Static contrast: same occupied boot mints the trailing spare.
    let mut engine = static_engine();
    let base = occupied_boot();
    let boot_reply = accepted(&mut engine, &base);
    assert!(
        ring_ids(&boot_reply, "out-a").len() > 2,
        "static engine appends the trailing spare"
    );
    assert!(
        !boot_reply.native_creations.is_empty(),
        "static engine desires native backing for the spare"
    );
}

#[test]
fn gn4_live_empty_native_survives_until_complete_disappearance() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);

    // Complete readback still listing both natives: empty native-1
    // stays (no local retirement/tombstone).
    let mut again = report_at(&base, 2);
    again.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
    let reply = accepted(&mut engine, &again);
    assert_eq!(ring_ids(&reply, "out-a"), ring);
    assert!(
        reply.workspaces.iter().all(|row| row.existence),
        "no removal desire"
    );
    assert!(reply.native_creations.is_empty());

    // Partial readback omitting native-1: incomplete evidence holds.
    let mut partial = report_at(&base, 3);
    partial.inventory_complete = false;
    partial.native = vec![obs("out-a", &["native-2"], "native-2")];
    partial.windows = vec![host_fact("win-a", "out-a", "native-2", 8)];
    let reply = accepted(&mut engine, &partial);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "partial omission never prunes"
    );

    // Complete omission: native-1 backs out; its row prunes.
    let mut gone = report_at(&base, 4);
    gone.native = vec![obs("out-a", &["native-2"], "native-2")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-2", 8)];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        vec![ring[1].clone()],
        "complete disappearance prunes the vanished row"
    );
    assert!(reply.workspaces.iter().all(|row| row.existence));
}

#[test]
fn unmanaged_fence_retains_identity_view_refusal() {
    // Narrowing guard for the sticky-derived view waiver in
    // `plan_shared_roster`: solely sticky-derived protection may let a
    // baseline-matching identity view switch mint its plan, but an
    // unmanaged occupant fencing the same native must retain the
    // refusal. Under a waiver borrowing every protected cause, the
    // selection below would mint a pending roster plan.
    fn obs_counts(counts: [u32; 3]) -> NativeObservation {
        let mut row = obs("out-a", &["native-1", "native-2", "native-3"], "native-1");
        for (slot, count) in row.occupancy.iter_mut().zip(counts) {
            slot.count = Some(count);
        }
        row
    }

    // Shared-roster slots gate on host-owned + shared_native_roster +
    // a per-output-local mode, unlike the AllOutputs helpers above;
    // `p5b_engine` carries that capability set.
    let mut engine = p5b_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![host_fact("win-a", "out-a", "native-2", 8)],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![obs_counts([0, 1, 0])];
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert!(ring.len() >= 2, "boot ring backs both natives: {ring:?}");

    let mut unmanaged = report_at(&base, 2);
    let mut win_u = host_fact("win-u", "out-a", "native-2", 60);
    win_u.managed = Some(false);
    unmanaged.windows.push(win_u);
    unmanaged.native = vec![obs_counts([0, 2, 0])];
    accepted(&mut engine, &unmanaged);
    assert!(
        engine.desired_shared_roster_plan().is_none(),
        "settled identity roster mints no plan: {:?}",
        engine.desired_shared_roster_plan()
    );

    let select = command_at(
        &unmanaged,
        3,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(ring[1].clone()),
        },
    );
    let (_reply, _settlements) = accepted_with_settlements(&mut engine, &select);
    assert!(
        engine.desired_shared_roster_plan().is_none(),
        "no roster plan minted past the unmanaged fence: {:?}",
        engine.desired_shared_roster_plan()
    );
}

fn pin_obs(output: &str, order: &[&str], counts: &[u32]) -> NativeObservation {
    let mut row = obs(output, order, order[0]);
    for (slot, count) in row.occupancy.iter_mut().zip(counts) {
        slot.count = Some(*count);
    }
    row
}

/// Boot a shared-roster engine whose `win-p` is pinned (derived-sticky)
/// on the second native, with `win-c` the ordinary sibling on the same
/// native and `win-a` on the first. Returns the engine, the pinned
/// report (seq 2, reusable as a command base), and the boot ring.
fn pin_setup(
    order: &[&str],
    boot_counts: &[u32],
    pinned_counts: &[u32],
    tail_window: Option<&str>,
) -> (WorldEngine, WorldReportV4, Vec<String>) {
    let mut windows = vec![
        host_fact("win-a", "out-a", order[0], 8),
        host_fact("win-p", "out-a", order[1], 60),
        host_fact("win-c", "out-a", order[1], 120),
    ];
    if let Some(tail) = tail_window {
        windows.push(host_fact(tail, "out-a", order[order.len() - 1], 180));
    }
    let mut engine = p5b_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![pin_obs("out-a", order, boot_counts)];
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");

    let mut pinned = report_at(&base, 2);
    let mut win_p = host_fact("win-p", "out-a", order[1], 60);
    win_p.sticky = Some(true);
    let mut pinned_windows: Vec<_> = pinned
        .windows
        .iter()
        .map(|fact| {
            if fact.window.0 == "win-p" {
                win_p.clone()
            } else {
                fact.clone()
            }
        })
        .collect();
    pinned.windows = std::mem::take(&mut pinned_windows);
    pinned.native = vec![pin_obs("out-a", order, pinned_counts)];
    accepted(&mut engine, &pinned);
    assert!(
        engine
            .world
            .staged
            .derived
            .get(&WindowId("win-p".to_owned()))
            .is_some_and(|derived| derived.sticky),
        "win-p derives sticky after pinning"
    );
    assert_eq!(
        staged_home(&engine, "win-p"),
        Some(("out-a".to_owned(), ring[1].clone())),
        "pinned window keeps its homing on the second native"
    );
    assert!(
        engine.desired_shared_roster_plan().is_none(),
        "settled pinned identity roster mints no plan: {:?}",
        engine.desired_shared_roster_plan()
    );
    (engine, pinned, ring)
}

#[test]
fn sticky_pin_last_ordinary_leaves_backing_unchanged() {
    // Sending the last ordinary window off the pinned native must mint
    // its member step. The pinned slot's backing must stay native-2
    // (no removal, no relabel) meanwhile.
    let (mut engine, pinned, ring) = pin_setup(
        &["native-1", "native-2", "native-3"],
        &[1, 2, 0],
        &[1, 1, 0],
        None,
    );
    let mut send_base = pinned.clone();
    send_base.focused_global = "win-c".to_owned();
    let send = command_at(
        &send_base,
        3,
        WorldCommand::Send {
            window: WindowSubject::Window(WindowId("win-c".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: crate::directional::WorkspaceId(ring[0].clone()),
            follow: false,
        },
    );
    let (_reply, _settlements) = accepted_with_settlements(&mut engine, &send);
    let plan = engine
        .desired_shared_roster_plan()
        .expect("trailing plan minted past the sticky fence");
    assert_eq!(
        plan.slots[1],
        crate::world_roster::RosterSlot::Existing("native-2".to_owned()),
        "pinned backing slot unchanged"
    );
    assert!(
        plan.members.iter().any(|step| {
            step.window.0 == "win-c"
                && step.before.native == "native-2"
                && step.target != crate::world_roster::RosterSlot::Existing("native-2".to_owned())
        }),
        "last ordinary member leaves the pinned native for the first slot: {:?}",
        plan.members
    );
    assert!(
        plan.removals.iter().all(|step| step.native != "native-2"),
        "pinned native is never a removal: {:?}",
        plan.removals
    );
}

#[test]
fn sticky_pin_shrink_removes_other_slot() {
    // Five natives over a shrunken target once win-d and win-e close
    // and win-c is sent into the pinned row from native-3: shrink
    // must remove an empty surplus slot, never the sticky-protected
    // pinned slot. Retaining the pinned native costs win-c's step
    // into it, while removing it would let the emptied rows slide
    // up for free; only its protection keeps it retained.
    let order = ["native-1", "native-2", "native-3", "native-4", "native-5"];
    let mut engine = p5b_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-p", "out-a", "native-2", 60),
            host_fact("win-c", "out-a", "native-2", 120),
            host_fact("win-d", "out-a", "native-3", 140),
            host_fact("win-e", "out-a", "native-4", 180),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![pin_obs("out-a", &order, &[1, 2, 1, 1, 0])];
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert!(
        engine.desired_shared_roster_plan().is_none(),
        "boot identity roster mints no shrink plan: {:?}",
        engine.desired_shared_roster_plan()
    );

    let mut pinned = report_at(&base, 2);
    let mut win_p = host_fact("win-p", "out-a", "native-2", 60);
    win_p.sticky = Some(true);
    pinned.windows = pinned
        .windows
        .iter()
        .map(|fact| {
            if fact.window.0 == "win-p" {
                win_p.clone()
            } else {
                fact.clone()
            }
        })
        .collect();
    pinned.native = vec![pin_obs("out-a", &order, &[1, 1, 1, 1, 0])];
    accepted(&mut engine, &pinned);
    assert!(
        engine
            .world
            .staged
            .derived
            .get(&WindowId("win-p".to_owned()))
            .is_some_and(|derived| derived.sticky),
        "win-p derives sticky after pinning"
    );

    // Shrink report: win-d and win-e are gone and win-c is observed
    // on native-3, but an explicit send homes it on the pinned row
    // (ring[1]). The pinned native's ordinary backing is therefore
    // empty apart from this incoming step: retaining it costs that
    // step, removing it would not.
    let mut shrink = report_at(&base, 3);
    shrink.windows = vec![
        host_fact("win-a", "out-a", "native-1", 8),
        win_p.clone(),
        host_fact("win-c", "out-a", "native-3", 120),
    ];
    shrink.native = vec![pin_obs("out-a", &order, &[1, 0, 1, 0, 0])];
    shrink.focused_global = "win-c".to_owned();
    let send = command_at(
        &shrink,
        3,
        WorldCommand::Send {
            window: WindowSubject::Window(WindowId("win-c".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: crate::directional::WorkspaceId(ring[1].clone()),
            follow: false,
        },
    );
    let (_reply, _settlements) = accepted_with_settlements(&mut engine, &send);
    let plan = engine
        .desired_shared_roster_plan()
        .expect("shrink plan minted past the sticky fence");
    assert!(
        plan.members.iter().any(|step| {
            step.window.0 == "win-c"
                && step.before.native == "native-3"
                && step.target == crate::world_roster::RosterSlot::Existing("native-2".to_owned())
        }),
        "incoming member step lands on the retained pinned native: {:?}",
        plan.members
    );
    assert!(
        plan.slots
            .iter()
            .any(|slot| *slot == crate::world_roster::RosterSlot::Existing("native-2".to_owned())),
        "pinned slot retained under shrink: {:?}",
        plan.slots
    );
    assert!(
        plan.removals.iter().all(|step| step.native != "native-2"),
        "shrink never removes the pinned slot: {:?}",
        plan.removals
    );
    assert!(
        !plan.removals.is_empty(),
        "shrink removes some other surplus slot: {:?}",
        plan.removals
    );
}

#[test]
fn sticky_pin_trailing_select_from_pinned() {
    // Append destination: the command report occupies the backed
    // spare on native-3 (win-a keeps ws-1 occupied, so no row
    // prunes), and the trailing select then materializes a fresh
    // row past the native order. The view step leaves the
    // sticky-protected native-2 for that appended slot, so it can
    // mint only through the solely-sticky waiver in step
    // availability.
    let (mut engine, pinned, _ring) = pin_setup(
        &["native-1", "native-2", "native-3"],
        &[1, 2, 0],
        &[1, 1, 0],
        None,
    );
    let mut on_pinned = pinned.clone();
    on_pinned
        .windows
        .push(host_fact("win-d", "out-a", "native-3", 180));
    let mut row = pin_obs("out-a", &["native-1", "native-2", "native-3"], &[1, 1, 1]);
    row.current_native = Some("native-2".to_owned());
    on_pinned.native = vec![row];
    let select = command_at(
        &on_pinned,
        3,
        WorldCommand::SelectTrailing {
            output: Some(OutputId("out-a".to_owned())),
        },
    );
    let (_reply, settlements) = accepted_with_settlements(&mut engine, &select);
    assert_eq!(refusal(&settlements, 3), None, "trailing select accepted");
    let plan = engine
        .desired_shared_roster_plan()
        .expect("trailing select plan minted past the sticky fence");
    assert!(
        plan.views.iter().any(|step| {
            step.output.0 == "out-a"
                && step.before == "native-2"
                && matches!(step.target, crate::world_roster::RosterSlot::Append(_))
        }),
        "view leaves the pinned native for the appended slot: {:?}",
        plan.views
    );
}

#[test]
fn sticky_pin_trailing_send_from_pinned() {
    // Append destination: the command report occupies the backed
    // spare on native-3 (win-a keeps ws-1 occupied, so no row
    // prunes), and SendNumbered(0) then sends win-c to a fresh row
    // past the native order. The member step leaves the
    // sticky-protected native-2 for that appended slot, so it can
    // mint only through the solely-sticky waiver in step
    // availability.
    let (mut engine, pinned, _ring) = pin_setup(
        &["native-1", "native-2", "native-3"],
        &[1, 2, 0],
        &[1, 1, 0],
        None,
    );
    let mut send_base = pinned.clone();
    send_base
        .windows
        .push(host_fact("win-d", "out-a", "native-3", 180));
    send_base.native = vec![pin_obs(
        "out-a",
        &["native-1", "native-2", "native-3"],
        &[1, 1, 1],
    )];
    send_base.focused_global = "win-c".to_owned();
    let send = command_at(
        &send_base,
        3,
        WorldCommand::SendNumbered {
            window: WindowSubject::Window(WindowId("win-c".to_owned())),
            source: SendSource::Explicit(OutputId("out-a".to_owned())),
            index: 0,
            follow: false,
        },
    );
    let (_reply, settlements) = accepted_with_settlements(&mut engine, &send);
    assert_eq!(refusal(&settlements, 3), None, "append send accepted");
    let plan = engine
        .desired_shared_roster_plan()
        .expect("append send plan minted past the sticky fence");
    assert!(
        plan.members.iter().any(|step| {
            step.window.0 == "win-c"
                && step.before.native == "native-2"
                && matches!(step.target, crate::world_roster::RosterSlot::Append(_))
        }),
        "member leaves the pinned native for the appended slot: {:?}",
        plan.members
    );
}

#[test]
fn sticky_pin_held_fence_refuses() {
    // Held plus pinned: the fence is no longer solely sticky-derived,
    // so selecting the pinned row must not mint a roster plan.
    let (mut engine, pinned, ring) = pin_setup(
        &["native-1", "native-2", "native-3"],
        &[1, 2, 0],
        &[1, 1, 0],
        None,
    );
    // The pinned window arrives on a narrow held row this report:
    // its retained homing (the pinned native's row) enters the held
    // scopes, so the fence is held-plus-pinned, not solely
    // sticky-derived. win-c's fact stays readable on that native but
    // sticky, so it is no member at all: no member carries a missing
    // before-home, and no raw fact on the native is unmanaged, so
    // neither can fence the native on its own. (Counts exclude both
    // sticky facts on native-2.)
    let mut unreadable = pinned.clone();
    unreadable.windows = unreadable
        .windows
        .iter()
        .filter(|fact| fact.window.0 != "win-p")
        .map(|fact| {
            if fact.window.0 == "win-c" {
                let mut fact = fact.clone();
                fact.sticky = Some(true);
                fact
            } else {
                fact.clone()
            }
        })
        .collect();
    unreadable.held_windows = vec![HeldWindowRow {
        window: WindowId("win-p".to_owned()),
        ordinal: 1,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    unreadable.native = vec![pin_obs(
        "out-a",
        &["native-1", "native-2", "native-3"],
        &[1, 0, 0],
    )];
    let send = command_at(
        &unreadable,
        3,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(ring[1].clone()),
        },
    );
    let (_reply, _settlements) = accepted_with_settlements(&mut engine, &send);
    assert!(
        engine.desired_shared_roster_plan().is_none(),
        "held-plus-pinned fence mints no roster plan: {:?}",
        engine.desired_shared_roster_plan()
    );
}

#[test]
fn sticky_pin_two_outputs_share_desktop() {
    // The pin is homed on out-b's domain for shared native-2; a member
    // step on out-a leaving that native still mints, and both outputs
    // keep their baseline identity on the pinned slot.
    let order = ["native-1", "native-2", "native-3"];
    let mut engine = p5b_engine();
    let mut base = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-c", "out-a", "native-2", 60),
            host_fact("win-c2", "out-a", "native-2", 120),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-p", "out-b", "native-2", 1980),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        pin_obs("out-a", &order, &[2, 3, 0]),
        pin_obs("out-b", &order, &[2, 3, 0]),
    ];
    let boot_reply = accepted(&mut engine, &base);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert!(
        ring_a.len() >= 2,
        "boot ring backs both natives: {ring_a:?}"
    );

    let mut pinned = report_at(&base, 2);
    let mut win_p = host_fact("win-p", "out-b", "native-2", 1980);
    win_p.sticky = Some(true);
    pinned.windows = pinned
        .windows
        .iter()
        .map(|fact| {
            if fact.window.0 == "win-p" {
                win_p.clone()
            } else {
                fact.clone()
            }
        })
        .collect();
    pinned.native = vec![
        pin_obs("out-a", &order, &[2, 2, 0]),
        pin_obs("out-b", &order, &[2, 2, 0]),
    ];
    accepted(&mut engine, &pinned);
    assert!(
        engine
            .world
            .staged
            .derived
            .get(&WindowId("win-p".to_owned()))
            .is_some_and(|derived| derived.sticky),
        "win-p derives sticky after pinning"
    );

    let mut send_base = pinned.clone();
    send_base.focused_global = "win-c".to_owned();
    let send = command_at(
        &send_base,
        3,
        WorldCommand::Send {
            window: WindowSubject::Window(WindowId("win-c".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: crate::directional::WorkspaceId(ring_a[0].clone()),
            follow: false,
        },
    );
    let (_reply, _settlements) = accepted_with_settlements(&mut engine, &send);
    let plan = engine
        .desired_shared_roster_plan()
        .expect("cross-output plan minted past the sticky fence");
    assert_eq!(
        plan.slots[1],
        crate::world_roster::RosterSlot::Existing("native-2".to_owned()),
        "shared pinned backing slot unchanged"
    );
    assert!(
        plan.members.iter().any(|step| {
            step.window.0 == "win-c" && step.output.0 == "out-a" && step.before.native == "native-2"
        }),
        "out-a member step leaves the shared pinned native: {:?}",
        plan.members
    );
    assert!(
        plan.removals.iter().all(|step| step.native != "native-2"),
        "pinned shared native is never a removal: {:?}",
        plan.removals
    );
}

#[test]
fn gn4_static_secondary_keeps_view_output_precedence() {
    let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-a1", 8),
            host_fact("win-b", "out-b", "native-b1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-a1", "native-a2"], "native-a1"),
        obs("out-b", &["native-b1"], "native-b1"),
    ];
    base.primary_output = Some(OutputId("out-a".to_owned()));
    let boot_reply = accepted(&mut engine, &base);
    let b_ring = ring_ids(&boot_reply, "out-b");
    assert_eq!(b_ring.len(), 1);

    let report = command_at(
        &base,
        2,
        WorldCommand::SelectTrailing {
            output: Some(OutputId("out-b".to_owned())),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 2),
        Some(CommandRejectKind::ViewOutputUnknown),
        "static secondary keeps view-output precedence"
    );
    assert_eq!(ring_ids(&reply, "out-b"), b_ring);
}

#[test]
fn static_secondary_click_focuses_remembered_without_view_write() {
    let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-a1", 8),
            host_fact("win-b", "out-b", "native-b1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-a1", "native-a2"], "native-a1"),
        obs("out-b", &["native-b1"], "native-b1"),
    ];
    base.primary_output = Some(OutputId("out-a".to_owned()));
    let boot_reply = accepted(&mut engine, &base);
    let b_ring = ring_ids(&boot_reply, "out-b");
    assert_eq!(b_ring.len(), 1, "static secondary keeps one row");
    let b_ws = b_ring[0].clone();

    // Remember win-b on the static secondary, then genuinely focus win-a.
    let mut remember = report_at(&base, 2);
    remember.focused_global = "win-b".to_owned();
    accepted(&mut engine, &remember);
    let mut back = report_at(&base, 3);
    back.focused_global = "win-a".to_owned();
    accepted(&mut engine, &back);

    let click = command_at(
        &base,
        4,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(b_ws.clone()),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &click);
    assert_eq!(
        refusal(&settlements, 4),
        None,
        "static click is not refused"
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|req| req.target.clone()),
        Some(crate::world_report::FocusTarget::Window(WindowId(
            "win-b".to_owned()
        ))),
        "static click focuses the remembered window without a view write"
    );
    assert!(
        !reply
            .transfers
            .iter()
            .any(|row| row.kind == TransferKind::View && row.target_output.0 == "out-b"),
        "no native view write for the static secondary: {:?}",
        reply.transfers
    );
}

#[test]
fn static_secondary_empty_click_latches_without_focus_or_view_write() {
    let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![host_fact("win-a", "out-a", "native-a1", 8)],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-a1", "native-a2"], "native-a1"),
        obs("out-b", &["native-b1"], "native-b1"),
    ];
    base.primary_output = Some(OutputId("out-a".to_owned()));
    let boot_reply = accepted(&mut engine, &base);
    let b_ring = ring_ids(&boot_reply, "out-b");
    assert_eq!(b_ring.len(), 1);
    let b_ws = b_ring[0].clone();

    let click = command_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(b_ws.clone()),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &click);
    assert_eq!(
        refusal(&settlements, 2),
        None,
        "empty static click is not refused"
    );
    assert!(
        reply.focus_request.is_none(),
        "empty static click focuses nothing"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "empty static click latches its display active"
    );
    assert!(
        !reply
            .transfers
            .iter()
            .any(|row| row.kind == TransferKind::View && row.target_output.0 == "out-b"),
        "no native view write for the static secondary: {:?}",
        reply.transfers
    );

    // An unknown workspace on the static secondary still refuses.
    let stale = command_at(
        &base,
        3,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId("ws-gone".to_owned()),
        },
    );
    let (_, settlements) = accepted_with_settlements(&mut engine, &stale);
    assert_eq!(
        refusal(&settlements, 3),
        Some(CommandRejectKind::ViewTargetUnknown),
        "unknown static workspace refuses as a stale click"
    );
}

#[test]
fn gn4_vanished_target_retires_flight_and_selection() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    // Select the empty native-1 row with follow semantics so a retained
    // selection/view flight exists; then vanish its native on complete
    // evidence.
    let report = command_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(ring[0].clone()),
        },
    );
    let (_reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);

    let mut gone = report_at(&base, 3);
    gone.native = vec![obs("out-a", &["native-2"], "native-2")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-2", 8)];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[1].clone()]);
    assert!(
        reply
            .transfers
            .iter()
            .all(|t| t.target_workspace != ring[0]),
        "vanished target flight retired, never republished"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(ring[1].as_str()),
        "view falls back to the surviving row"
    );
}

/// Window on native-1; native-2 is an empty backed trailing spare.
fn spare_boot() -> WorldReportV4 {
    let mut report = boot();
    report.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    report
}

fn select_at(base: &WorldReportV4, seq: u64, workspace: &str) -> WorldReportV4 {
    command_at(
        base,
        seq,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        },
    )
}

fn has_transfer(reply: &WorldReplyV4, workspace: &str, kind: &TransferKind) -> bool {
    reply
        .transfers
        .iter()
        .any(|t| t.target_workspace == workspace && &t.kind == kind)
}

#[test]
fn gn4_armed_noncurrent_view_target_retires_on_vanish() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);
    // native-1 is current; select the non-current native-2 row so a
    // genuine armed View flight exists.
    let report = select_at(&base, 2, &ring[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(
        has_transfer(&reply, &ring[1], &TransferKind::View),
        "armed non-current view flight publishes before vanish: {:?}",
        reply.transfers
    );

    // Complete disappearance of native-2 (window rehoused on native-1).
    let mut gone = report_at(&base, 3);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &gone);
    assert!(
        !has_transfer(&reply, &ring[1], &TransferKind::View),
        "vanished view flight retired at source, never republishes"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(ring[0].as_str()),
        "view falls back to the surviving row"
    );

    // A follow-up idle report keeps the flight gone and prunes the row.
    let mut idle = report_at(&base, 4);
    idle.native = vec![obs("out-a", &["native-1"], "native-1")];
    idle.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &idle);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[0].clone()]);
    assert!(reply.transfers.is_empty());
}

#[test]
fn gn4_partial_evidence_holds_flight_then_complete_retires() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    let report = select_at(&base, 2, &ring[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(has_transfer(&reply, &ring[1], &TransferKind::View));

    // Partial evidence omitting native-2: retained flight and row hold.
    let mut partial = report_at(&base, 3);
    partial.inventory_complete = false;
    partial.native = vec![obs("out-a", &["native-1"], "native-1")];
    partial.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &partial);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "partial evidence never prunes"
    );
    assert!(
        has_transfer(&reply, &ring[1], &TransferKind::View),
        "partial evidence never retires the retained flight"
    );

    // Complete evidence: retirement owns the flight now.
    let mut gone = report_at(&base, 4);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &gone);
    assert!(
        !has_transfer(&reply, &ring[1], &TransferKind::View),
        "complete evidence retires the retained flight"
    );
    assert_eq!(view(&reply, "out-a").as_deref(), Some(ring[0].as_str()));
}

#[test]
fn gn4_follow_send_flight_retires_on_vanish() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = spare_boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);
    // SendNumbered(2) = second row (backed empty native-2), follow.
    let send = WorldCommand::SendNumbered {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        source: SendSource::Explicit(OutputId("out-a".to_owned())),
        index: 2,
        follow: true,
    };
    let report = command_at(&base, 2, send);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None, "backed target accepts send");
    assert!(
        reply
            .transfers
            .iter()
            .any(|t| t.target_workspace == ring[1] && matches!(t.kind, TransferKind::Window(_))),
        "window flight armed before vanish: {:?}",
        reply.transfers
    );

    let mut gone = report_at(&base, 3);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &gone);
    assert!(
        reply
            .transfers
            .iter()
            .all(|t| t.target_workspace != ring[1]),
        "vanished send target flight retired, never republishes"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(ring[0].as_str()),
        "follow view falls back to the surviving row"
    );
}

#[test]
fn gn4_backed_trailing_reuse_and_append_both_scopes() {
    for scope in [
        NativeSelectorScope::AllOutputs,
        NativeSelectorScope::PrimaryOnly,
    ] {
        let mut engine = gn4_engine(scope);
        let mut base = spare_boot();
        base.windows = vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ];
        let boot_reply = accepted(&mut engine, &base);
        let ring = ring_ids(&boot_reply, "out-a");
        assert_eq!(ring.len(), 2, "backed spare adopted, none minted");

        // SelectTrailing reuses the backed empty trailing row.
        let report = command_at(
            &base,
            2,
            WorldCommand::SelectTrailing {
                output: Some(OutputId("out-a".to_owned())),
            },
        );
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 2),
            None,
            "backed trailing select accepted"
        );
        assert_eq!(view(&reply, "out-a").as_deref(), Some(ring[1].as_str()));
        assert_eq!(ring_ids(&reply, "out-a"), ring, "reuse mints no row");
        assert!(reply.native_creations.is_empty());

        // SendNumbered(0) appends to the backed spare (source keeps a
        // second member, so the adjacent sole-member guard stays out).
        let send = WorldCommand::SendNumbered {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            source: SendSource::Explicit(OutputId("out-a".to_owned())),
            index: 0,
            follow: false,
        };
        let report = command_at(&base, 3, send);
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(refusal(&settlements, 3), None, "backed append accepted");
        assert!(
            reply
                .transfers
                .iter()
                .any(|t| t.target_workspace == ring[1]
                    && matches!(t.kind, TransferKind::Window(_))),
            "append flight targets the backed spare: {:?}",
            reply.transfers
        );
        assert_eq!(ring_ids(&reply, "out-a"), ring, "append mints no row");
        assert!(reply.native_creations.is_empty());
    }

    // Adjacent sole-member guard: a proven sole ordinary member does
    // not fill its adjacent local spare via a follow SendNumbered(0).
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let mut base = spare_boot();
    base.native[0].occupancy = vec![
        NativeOccupancy {
            native: "native-1".to_owned(),
            count: Some(1),
        },
        NativeOccupancy {
            native: "native-2".to_owned(),
            count: Some(0),
        },
    ];
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);
    let send = WorldCommand::SendNumbered {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        source: SendSource::Explicit(OutputId("out-a".to_owned())),
        index: 0,
        follow: true,
    };
    let report = command_at(&base, 2, send);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 2),
        None,
        "guard is a no-op, not a refusal"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|t| t.target_workspace != ring[1]),
        "sole member never fills the adjacent spare"
    );
    assert_eq!(ring_ids(&reply, "out-a"), ring);
}

fn gn4_shared_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            shared_native_roster: true,
            native_selector_scope: NativeSelectorScope::AllOutputs,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("generation")
}

#[test]
fn gn4_shared_conflict_bootstrap_fallback_then_readback() {
    let mut engine = gn4_shared_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    // Conflicting relative orders across outputs at bootstrap: the
    // fallback row survives, nothing prunes to an empty ring.
    base.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-2", "native-1"], "native-1"),
    ];
    let boot_reply = accepted(&mut engine, &base);
    assert!(
        boot_reply.workspaces.is_empty(),
        "conflicting orders hold bootstrap: no partial adoption, no fallback row"
    );
    assert!(boot_reply.native_creations.is_empty());

    // Aligned complete readback: conflict clears, natives adopt, and
    // no fallback row lingers beside the two adopted rows.
    let mut aligned = report_at(&base, 2);
    aligned.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1", "native-2"], "native-1"),
    ];
    let reply = accepted(&mut engine, &aligned);
    assert_eq!(
        ring_ids(&reply, "out-a").len(),
        2,
        "out-a adopts both natives"
    );
    assert_eq!(
        ring_ids(&reply, "out-b").len(),
        2,
        "out-b adopts both natives"
    );

    // Complete disappearance of native-2 prunes the adopted row.
    let mut gone = report_at(&base, 3);
    gone.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a").len(),
        1,
        "vanished row prunes on out-a"
    );
    assert_eq!(
        ring_ids(&reply, "out-b").len(),
        1,
        "vanished row prunes on out-b"
    );
}

#[test]
fn gn4_pending_explicit_focus_retires_on_vanish() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = occupied_boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);
    // Arm a real pending explicit focus through a production Focus
    // command on win-b (homed on the native-2 row): the run's winner
    // drain seats the pending row from the command effect, and the
    // cursor sits on win-a so a request is owed in the reply.
    let focus = command_at(
        &base,
        2,
        WorldCommand::Focus {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &focus);
    assert_eq!(refusal(&settlements, 2), None);
    // The armed pending focus publishes against ring[1] pre-vanish.
    let request = reply
        .focus_request
        .as_ref()
        .expect("armed explicit pending focus publishes pre-vanish");
    assert_eq!(
        request.workspace.as_str(),
        ring[1].as_str(),
        "pending focus scopes to win-b's home row: {:?}",
        reply.focus_request
    );
    assert_eq!(request.cause, FocusRequestCause::ExplicitCommand);
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("win-b".to_owned()))
    );

    // Complete vanish of native-2 (win-b rehoused on native-1): the
    // pending focus scoped to the pruned pair retires with cursor
    // restore, so no focus request ever names the pruned workspace.
    let mut gone = report_at(&base, 3);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![
        host_fact("win-a", "out-a", "native-1", 8),
        host_fact("win-b", "out-a", "native-1", 60),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[0].clone()]);
    assert!(
        reply
            .focus_request
            .as_ref()
            .is_none_or(|focus| focus.workspace != ring[1]),
        "pending focus naming the pruned row never publishes"
    );

    let mut idle = report_at(&base, 4);
    idle.native = vec![obs("out-a", &["native-1"], "native-1")];
    idle.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &idle);
    assert!(
        reply
            .focus_request
            .as_ref()
            .is_none_or(|focus| focus.workspace != ring[1]),
        "retired pending focus never republishes"
    );
}

#[test]
fn gn4_incoherent_occupied_target_holds_then_coherent_retires() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    let report = select_at(&base, 2, &ring[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(has_transfer(&reply, &ring[1], &TransferKind::View));

    // Incoherent evidence: the order omits native-2 completely, but
    // win-a's fact still places it on native-2. The captured occupied
    // fence holds both the row and its flight this report.
    let mut incoherent = report_at(&base, 3);
    incoherent.native = vec![obs("out-a", &["native-1"], "native-1")];
    incoherent.windows = vec![host_fact("win-a", "out-a", "native-2", 8)];
    let reply = accepted(&mut engine, &incoherent);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "occupied fact fences the row across binding deletion"
    );
    assert!(
        has_transfer(&reply, &ring[1], &TransferKind::View),
        "incoherent-but-occupied target keeps its flight"
    );

    // Coherent vanish (fact rehoused on native-1): retirement owns
    // the flight and the row prunes.
    let mut gone = report_at(&base, 4);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &gone);
    assert!(
        !has_transfer(&reply, &ring[1], &TransferKind::View),
        "coherent vanish retires the flight"
    );
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[0].clone()]);
}

#[test]
fn gn4_shared_divergent_readback_holds_then_aligned_retires() {
    let mut engine = gn4_shared_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1", "native-2"], "native-1"),
    ];
    let boot_reply = accepted(&mut engine, &base);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring_a.len(), 2, "aligned bootstrap adopts both natives");
    assert_eq!(ring_ids(&boot_reply, "out-b").len(), 2);

    // Arm a View flight to the non-current row on out-a.
    let report = select_at(&base, 2, &ring_a[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(
        has_transfer(&reply, &ring_a[1], &TransferKind::View),
        "armed shared view flight publishes pre-divergence"
    );

    // Divergent readback: out-a omits native-2 while out-b reverses
    // the relative order. Divergent evidence is non-authoritative:
    // established rings and the armed flight hold.
    let mut divergent = report_at(&base, 3);
    divergent.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-2", "native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &divergent);
    assert_eq!(
        ring_ids(&reply, "out-a").len(),
        2,
        "divergence never prunes out-a"
    );
    assert_eq!(
        ring_ids(&reply, "out-b").len(),
        2,
        "divergence never prunes out-b"
    );
    assert!(
        has_transfer(&reply, &ring_a[1], &TransferKind::View),
        "divergence never retires the armed flight"
    );

    // Aligned omission: both orders drop native-2, so the vanish is
    // authoritative and retirement plus prune own the row.
    let mut gone = report_at(&base, 4);
    gone.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a").len(),
        1,
        "aligned vanish prunes out-a"
    );
    assert_eq!(
        ring_ids(&reply, "out-b").len(),
        1,
        "aligned vanish prunes out-b"
    );
    assert!(
        !has_transfer(&reply, &ring_a[1], &TransferKind::View),
        "aligned vanish retires the flight"
    );
}

#[test]
fn gn4_shared_subset_readback_keeps_union_ring_then_aligned_prunes() {
    let mut engine = gn4_shared_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1", "native-2"], "native-1"),
    ];
    let boot_reply = accepted(&mut engine, &base);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring_a.len(), 2, "aligned bootstrap adopts both natives");
    assert_eq!(
        ring_ids(&boot_reply, "out-b"),
        ring_a,
        "shared rings mirror"
    );

    // Non-reversing subset: B reports only native-1 while the union
    // still carries native-2 through A. The coherent shared ring
    // keeps logical-2 on B (bound via the settled union), it is not
    // stripped as a local vanish.
    let mut subset = report_at(&base, 2);
    subset.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &subset);
    assert_eq!(
        ring_ids(&reply, "out-b"),
        ring_a,
        "subset readback keeps the coherent union ring on B"
    );
    assert_eq!(ring_ids(&reply, "out-a"), ring_a);

    // Aligned omission: both orders drop native-2, the vanish is
    // authoritative everywhere, and both rings prune to one row.
    let mut gone = report_at(&base, 3);
    gone.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring_a[0].clone()]);
    assert_eq!(ring_ids(&reply, "out-b"), vec![ring_a[0].clone()]);
}

#[test]
fn gn4_shared_subset_readback_keeps_armed_view_and_selection() {
    let mut engine = gn4_shared_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1", "native-2"], "native-1"),
    ];
    let boot_reply = accepted(&mut engine, &base);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring_a.len(), 2, "aligned bootstrap adopts both natives");
    assert_eq!(ring_ids(&boot_reply, "out-b"), ring_a);

    // Arm a shared View flight to the non-current row targeted at
    // out-b, the output whose later subset readback omits native-2.
    let report = command_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(ring_a[1].clone()),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(
        has_transfer(&reply, &ring_a[1], &TransferKind::View),
        "armed shared view flight publishes pre-subset: {:?}",
        reply.transfers
    );
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained.target.target_output.0 == "out-b"
                && retained.target.target_workspace == ring_a[1]
                && matches!(retained.target.kind, TransferKind::View)
        }),
        "view flight retained on out-b pre-subset"
    );
    assert!(
        !engine.world.settlement.retained_selection.is_empty(),
        "selection binding retained pre-subset"
    );

    // Non-reversing subset: out-a still carries native-2, out-b omits
    // it. The settled union binding keeps every row, and the prune
    // fences mean the armed flight, its selection, and pending focus
    // work survive: nothing was actually pruned.
    let mut subset = report_at(&base, 3);
    subset.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &subset);
    assert_eq!(ring_ids(&reply, "out-a"), ring_a);
    assert_eq!(
        ring_ids(&reply, "out-b"),
        ring_a,
        "subset readback keeps the union row on out-b"
    );
    assert!(
        has_transfer(&reply, &ring_a[1], &TransferKind::View),
        "subset readback never retires the armed view flight: {:?}",
        reply.transfers
    );
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained.target.target_output.0 == "out-b"
                && retained.target.target_workspace == ring_a[1]
                && matches!(retained.target.kind, TransferKind::View)
        }),
        "view flight still retained on out-b after subset"
    );
    assert!(
        !engine.world.settlement.retained_selection.is_empty(),
        "selection binding survives the subset readback"
    );

    // Aligned genuine vanish: both orders drop native-2, the row
    // actually prunes, and retirement owns the flight now.
    let mut gone = report_at(&base, 4);
    gone.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring_a[0].clone()]);
    assert_eq!(ring_ids(&reply, "out-b"), vec![ring_a[0].clone()]);
    assert!(
        !has_transfer(&reply, &ring_a[1], &TransferKind::View),
        "genuine aligned vanish still retires the flight"
    );
    assert!(
        !engine.world.settlement.retained.iter().any(|retained| {
            retained.target.target_workspace == ring_a[1]
                && matches!(retained.target.kind, TransferKind::View)
        }),
        "genuine vanish drops the retained flight at source"
    );
}

/// Shared aligned vanish where only the fenced output's sticky
/// member holds the second row, with a View flight armed to the
/// other output. The canonical tail copies the sorted-first
/// output's ring everywhere after retirement, so the fence must
/// hold the logical id on every output or the copy either
/// resurrects a pruned row whose flight retired, or erases the
/// fenced row under its member.
fn gn4_shared_member_fence_scenario(fenced_output: &str, other_output: &str) {
    let fenced_x = if fenced_output == "out-a" { 60 } else { 1980 };
    let mut engine = gn4_shared_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-c", fenced_output, "native-2", fenced_x),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1", "native-2"], "native-1"),
    ];
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2, "aligned bootstrap adopts both natives");
    assert_eq!(ring_ids(&boot_reply, "out-b"), ring);
    assert_eq!(
        member_home(&engine, "win-c"),
        Some((fenced_output.to_owned(), ring[1].clone())),
        "win-c homed on native-2's row at bootstrap"
    );

    // Arm a shared View flight to the non-current row on the other
    // output (the output whose pair the aligned vanish would prune).
    let report = command_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId(other_output.to_owned()),
            workspace: crate::directional::WorkspaceId(ring[1].clone()),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(
        has_transfer(&reply, &ring[1], &TransferKind::View),
        "armed shared view flight publishes pre-vanish (fenced={fenced_output}): {:?}",
        reply.transfers
    );
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained.target.target_output.0 == other_output
                && retained.target.target_workspace == ring[1]
                && matches!(retained.target.kind, TransferKind::View)
        }),
        "view flight retained on {other_output} pre-vanish"
    );
    assert!(
        !engine.world.settlement.retained_selection.is_empty(),
        "selection binding retained pre-vanish"
    );

    // Aligned vanish of native-2 on both outputs; win-c remains as a
    // sticky fact on native-2 at the fenced output only.
    let mut gone = report_at(&base, 3);
    gone.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let mut sticky = host_fact("win-c", fenced_output, "native-2", fenced_x);
    sticky.sticky = Some(true);
    gone.windows = vec![
        host_fact("win-a", "out-a", "native-1", 8),
        host_fact("win-b", "out-b", "native-1", 1928),
        sticky,
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "fenced logical held on out-a (fenced={fenced_output})"
    );
    assert_eq!(
        ring_ids(&reply, "out-b"),
        ring,
        "fenced logical held on out-b (fenced={fenced_output})"
    );
    assert!(
        has_transfer(&reply, &ring[1], &TransferKind::View),
        "fenced vanish never retires the armed flight (fenced={fenced_output}): {:?}",
        reply.transfers
    );
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained.target.target_output.0 == other_output
                && retained.target.target_workspace == ring[1]
                && matches!(retained.target.kind, TransferKind::View)
        }),
        "view flight still retained on {other_output} after fenced vanish"
    );
    assert!(
        !engine.world.settlement.retained_selection.is_empty(),
        "selection binding survives the fenced vanish"
    );
    assert_eq!(
        member_home(&engine, "win-c"),
        Some((fenced_output.to_owned(), ring[1].clone())),
        "fenced member home preserved"
    );
    assert_eq!(
        staged_home(&engine, "win-c"),
        Some((fenced_output.to_owned(), ring[1].clone())),
        "fenced member staged membership preserved"
    );
    assert_eq!(
        window_workspace(&reply, "win-c").as_deref(),
        Some(ring[1].as_str()),
        "fenced member publishes in its held workspace"
    );

    // Fence clears: win-c rehoused on native-1 with a plain fact, so
    // the row actually prunes everywhere and retirement owns it.
    let mut cleared = report_at(&base, 4);
    cleared.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    cleared.windows = vec![
        host_fact("win-a", "out-a", "native-1", 8),
        host_fact("win-b", "out-b", "native-1", 1928),
        host_fact("win-c", fenced_output, "native-1", fenced_x),
    ];
    let reply = accepted(&mut engine, &cleared);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[0].clone()]);
    assert_eq!(ring_ids(&reply, "out-b"), vec![ring[0].clone()]);
    assert!(
        !has_transfer(&reply, &ring[1], &TransferKind::View),
        "cleared fence lets genuine vanish retire the flight"
    );
    assert!(
        !engine.world.settlement.retained.iter().any(|retained| {
            retained.target.target_workspace == ring[1]
                && matches!(retained.target.kind, TransferKind::View)
        }),
        "cleared fence drops the retained flight at source"
    );
    assert_eq!(
        member_home(&engine, "win-c"),
        Some((fenced_output.to_owned(), ring[0].clone())),
        "member home follows the surviving binding after fence clears"
    );
    assert_eq!(
        window_workspace(&reply, "win-c").as_deref(),
        Some(ring[0].as_str()),
        "member publishes in the surviving workspace after fence clears"
    );
}

#[test]
fn gn4_shared_first_output_member_fence_keeps_armed_view_on_sibling() {
    gn4_shared_member_fence_scenario("out-a", "out-b");
}

#[test]
fn gn4_shared_sibling_member_fence_keeps_armed_view_on_first() {
    gn4_shared_member_fence_scenario("out-b", "out-a");
}

#[test]
fn gn4_held_window_fenced_vanish_keeps_armed_view() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = occupied_boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);
    let report = select_at(&base, 2, &ring[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(
        has_transfer(&reply, &ring[1], &TransferKind::View),
        "armed view flight publishes pre-vanish: {:?}",
        reply.transfers
    );

    // Vanish native-2 on complete evidence, but win-b (homed on its
    // row) arrives as a narrowly held row: live presence with no
    // usable fact fences the row, so the armed flight survives.
    let mut held = report_at(&base, 3);
    held.native = vec![obs("out-a", &["native-1"], "native-1")];
    held.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    held.held_windows = vec![HeldWindowRow {
        window: WindowId("win-b".to_owned()),
        ordinal: 1,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    let reply = accepted(&mut engine, &held);
    assert!(
        engine
            .world
            .staged
            .held_windows
            .iter()
            .any(|row| row.window.0 == "win-b"),
        "held win-b row staged for the vanish report"
    );
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "held home fences the vanished row"
    );
    assert!(
        has_transfer(&reply, &ring[1], &TransferKind::View),
        "held-fenced vanish never retires the armed flight: {:?}",
        reply.transfers
    );
    assert_eq!(
        member_home(&engine, "win-b"),
        Some(("out-a".to_owned(), ring[1].clone())),
        "held member keeps its home"
    );

    // Coherent vanish with the held row released (win-b rehoused on
    // native-1): the row actually prunes and retirement owns it.
    let mut gone = report_at(&base, 4);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![
        host_fact("win-a", "out-a", "native-1", 8),
        host_fact("win-b", "out-a", "native-1", 60),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[0].clone()]);
    assert!(
        !has_transfer(&reply, &ring[1], &TransferKind::View),
        "released held fence lets genuine vanish retire the flight"
    );
}

/// Boot with win-a homed on the second row (native-2 of [native-1,
/// native-2]); each member-fence variant then vanishes native-2.
fn gn4_member_home_boot() -> (WorldEngine, WorldReportV4, Vec<String>) {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2, "both natives adopted at bootstrap");
    assert_eq!(
        member_home(&engine, "win-a"),
        Some(("out-a".to_owned(), ring[1].clone())),
        "win-a homed on native-2's row at bootstrap"
    );
    (engine, base, ring)
}

#[test]
fn gn4_sticky_member_home_fences_vanished_native() {
    let (mut engine, base, ring) = gn4_member_home_boot();
    // win-a stays on the vanishing native-2 as a sticky fact: sticky
    // membership keeps its retained home, so the row fences instead
    // of pruning out from under the lifetime.
    let mut gone = report_at(&base, 2);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    let mut sticky = host_fact("win-a", "out-a", "native-2", 8);
    sticky.sticky = Some(true);
    gone.windows = vec![sticky];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "sticky member's home row survives the vanish"
    );
    assert_eq!(
        member_home(&engine, "win-a"),
        Some(("out-a".to_owned(), ring[1].clone())),
        "sticky member home preserved"
    );
    assert_eq!(
        staged_home(&engine, "win-a"),
        Some(("out-a".to_owned(), ring[1].clone())),
        "sticky member staged membership preserved"
    );
    assert_eq!(
        window_workspace(&reply, "win-a").as_deref(),
        Some(ring[1].as_str()),
        "sticky window publishes in its fenced home workspace"
    );
}

#[test]
fn gn4_unknown_native_member_home_fences_vanished_native() {
    let (mut engine, base, ring) = gn4_member_home_boot();
    // Unknown native membership (`Null`): core cannot guess the new
    // workspace, so the retained home fences fail-closed.
    let mut gone = report_at(&base, 2);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    let mut unknown = host_fact("win-a", "out-a", "native-2", 8);
    unknown.native_workspace = NativeWorkspaceFact::Null;
    gone.windows = vec![unknown];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "unknown-native member's home row survives the vanish"
    );
    assert_eq!(
        member_home(&engine, "win-a"),
        Some(("out-a".to_owned(), ring[1].clone())),
        "unknown-native member home preserved"
    );
    assert_eq!(
        staged_home(&engine, "win-a"),
        Some(("out-a".to_owned(), ring[1].clone())),
        "unknown-native member staged membership preserved"
    );
    assert_eq!(
        window_workspace(&reply, "win-a").as_deref(),
        Some(ring[1].as_str()),
        "unknown-native window publishes in its fenced home workspace"
    );
}

#[test]
fn gn4_unknown_output_member_home_fences_vanished_native() {
    let (mut engine, base, ring) = gn4_member_home_boot();
    // Unknown output: only one coordinate is known, so the retained
    // home fences fail-closed exactly like unknown native membership.
    let mut gone = report_at(&base, 2);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    let mut unknown = host_fact("win-a", "out-a", "native-1", 8);
    unknown.output = None;
    gone.windows = vec![unknown];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "unknown-output member's home row survives the vanish"
    );
    assert_eq!(
        member_home(&engine, "win-a"),
        Some(("out-a".to_owned(), ring[1].clone())),
        "unknown-output member home preserved"
    );
    assert_eq!(
        staged_home(&engine, "win-a"),
        Some(("out-a".to_owned(), ring[1].clone())),
        "unknown-output member staged membership preserved"
    );
}

#[test]
fn gn4_known_rehomed_member_allows_home_prune() {
    let (mut engine, base, ring) = gn4_member_home_boot();
    // Known surviving rehome: a non-sticky fact on native-1 resolves
    // to the surviving native-1 binding, so the old home loses its
    // fence and prunes while the window stages onto the survivor.
    let mut gone = report_at(&base, 2);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        vec![ring[0].clone()],
        "known rehome lets the vanished home row prune"
    );
    assert_eq!(
        member_home(&engine, "win-a"),
        Some(("out-a".to_owned(), ring[0].clone())),
        "rehomed member home follows the surviving binding"
    );
    assert_eq!(
        staged_home(&engine, "win-a"),
        Some(("out-a".to_owned(), ring[0].clone())),
        "rehomed member staged membership follows the survivor"
    );
    assert_eq!(
        window_workspace(&reply, "win-a").as_deref(),
        Some(ring[0].as_str()),
        "rehomed window publishes in the surviving workspace"
    );
}

#[test]
fn gn4_primary_only_history_baseline_primes_after_bootstrap_and_prune() {
    let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2, "both natives adopted at bootstrap");
    // The canonical tail primes the observed baseline for the adopted
    // current (`native-1`): no previous yet, baseline names the boot view.
    assert_eq!(
        engine.world.workspace.history.baseline("out-a").as_deref(),
        Some(ring[0].as_str()),
        "bootstrap observation primes the baseline"
    );

    // An observed native switch to `native-2` records it as previous.
    let mut switched = report_at(&base, 2);
    switched.native = vec![obs("out-a", &["native-1", "native-2"], "native-2")];
    accepted(&mut engine, &switched);
    assert_eq!(
        engine.world.workspace.history.previous("out-a").as_deref(),
        Some(ring[0].as_str()),
        "first observed switch records the boot view as previous"
    );

    // The recorded previous drives a real `SelectPrevious` command: the
    // settlement accepts, the published view moves to the boot row, and a
    // view flight targets it.
    let previous_cmd = command_at(
        &switched,
        3,
        WorldCommand::SelectPrevious {
            output: Some(OutputId("out-a".to_owned())),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &previous_cmd);
    assert_eq!(
        refusal(&settlements, 3),
        None,
        "SelectPrevious after bootstrap switch accepted"
    );
    assert_eq!(view(&reply, "out-a").as_deref(), Some(ring[0].as_str()));
    assert!(
        has_transfer(&reply, &ring[0], &TransferKind::View),
        "SelectPrevious flies the view to the recorded previous row"
    );

    // The host echo of that flight records the other row as previous.
    let mut back = report_at(&base, 4);
    back.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
    accepted(&mut engine, &back);
    assert_eq!(
        engine.world.workspace.history.previous("out-a").as_deref(),
        Some(ring[1].as_str())
    );

    // Toggle back onto `native-2` by command and let the echo record the
    // boot row as previous again, so the viewed row is `native-2` when it
    // vanishes below.
    let previous_cmd = command_at(
        &back,
        5,
        WorldCommand::SelectPrevious {
            output: Some(OutputId("out-a".to_owned())),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &previous_cmd);
    assert_eq!(refusal(&settlements, 5), None);
    assert_eq!(view(&reply, "out-a").as_deref(), Some(ring[1].as_str()));
    assert!(has_transfer(&reply, &ring[1], &TransferKind::View));

    let mut switched_back = report_at(&base, 6);
    switched_back.native = vec![obs("out-a", &["native-1", "native-2"], "native-2")];
    accepted(&mut engine, &switched_back);

    // Vanish native-2 while it is viewed: the prune drops the row, the
    // host readback (`native-1` current) falls the published view back
    // to the survivor, and history naming the vanished row clears.
    let mut gone = report_at(&base, 7);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let gone_reply = accepted(&mut engine, &gone);
    assert_eq!(ring_ids(&gone_reply, "out-a"), vec![ring[0].clone()]);
    assert_eq!(
        view(&gone_reply, "out-a").as_deref(),
        Some(ring[0].as_str()),
        "published view falls back to the survivor when the viewed row vanishes"
    );
    assert!(
        engine.world.workspace.history.previous("out-a").is_none(),
        "previous naming the vanished row clears on prune"
    );
    assert_eq!(
        engine.world.workspace.history.baseline("out-a").as_deref(),
        Some(ring[0].as_str()),
        "baseline tracks the surviving current"
    );

    // `SelectPrevious` after the prune is a production no-op, not a
    // refusal and never a flight to the vanished row: the fallback view
    // already sits on the only surviving previous candidate.
    let previous_cmd = command_at(
        &gone,
        8,
        WorldCommand::SelectPrevious {
            output: Some(OutputId("out-a".to_owned())),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &previous_cmd);
    assert_eq!(
        refusal(&settlements, 8),
        None,
        "SelectPrevious after prune fallback accepted as no-op"
    );
    assert_eq!(view(&reply, "out-a").as_deref(), Some(ring[0].as_str()));
    assert!(
        reply
            .transfers
            .iter()
            .all(|t| t.target_workspace == ring[0]),
        "no flight targets the vanished row after prune fallback"
    );
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[0].clone()]);
}

#[test]
fn gn4_shared_view_fallback_mirrors_across_outputs() {
    let mut engine = gn4_shared_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1", "native-2"], "native-1"),
    ];
    let boot_reply = accepted(&mut engine, &base);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring_a.len(), 2);
    assert_eq!(ring_ids(&boot_reply, "out-b"), ring_a);
    assert_eq!(
        view(&boot_reply, "out-a").as_deref(),
        Some(ring_a[0].as_str())
    );
    assert_eq!(
        view(&boot_reply, "out-b").as_deref(),
        Some(ring_a[0].as_str())
    );

    // Commandless external native switches: the tail's shared
    // observation records the departing view, so SelectPrevious has a
    // shared history to resolve after the switch back.
    let mut switched = report_at(&base, 2);
    switched.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-2"),
        obs("out-b", &["native-1", "native-2"], "native-2"),
    ];
    accepted(&mut engine, &switched);
    let mut back = report_at(&base, 3);
    back.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1", "native-2"], "native-1"),
    ];
    accepted(&mut engine, &back);
    assert_eq!(
        engine.world.workspace.history.shared_previous().as_deref(),
        Some(ring_a[1].as_str()),
        "shared observation records the external switch"
    );
    assert!(
        matches!(
            engine.preview_selection(&WorldCommand::SelectPrevious {
                output: Some(OutputId("out-a".to_owned())),
            }),
            SelectionResolution::Existing { ref workspace, .. } if workspace == &ring_a[1]
        ),
        "SelectPrevious resolves the recorded shared history"
    );

    // Arm a non-current shared view, then vanish its native on aligned
    // complete evidence on both outputs. The fallback survivor mirrors
    // to every live output in the same report.
    let report = select_at(&base, 4, &ring_a[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 4), None);
    assert!(has_transfer(&reply, &ring_a[1], &TransferKind::View));

    let mut gone = report_at(&base, 5);
    gone.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring_a[0].clone()]);
    assert_eq!(ring_ids(&reply, "out-b"), vec![ring_a[0].clone()]);
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(ring_a[0].as_str()),
        "out-a falls back to the survivor"
    );
    assert_eq!(
        view(&reply, "out-b").as_deref(),
        Some(ring_a[0].as_str()),
        "out-b mirrors the same fallback in the same report"
    );
    assert!(
        !engine
            .world
            .layout
            .domain_keys()
            .iter()
            .any(|key| key.workspace.0 == ring_a[1]),
        "tail cleanup drops the vanished row's layout domain"
    );
}

#[test]
fn gn4_primary_only_incomplete_readback_unbacked_trailing_refuses() {
    // Incomplete initial readback (no complete native order): the
    // non-shared bootstrap still mints its fallback singleton so the
    // reply publishes a row and a view, but that row carries no native
    // backing. GN4 trailing `Reuse` must not treat it as an observed
    // spare: preview and dispatch refuse `selection-unknown` without
    // minting, flying, or desiring native creation.
    let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
    let mut incomplete = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![],
        vec![],
        "",
        None,
        None,
    );
    incomplete.primary_output = Some(OutputId("out-a".to_owned()));
    let boot_reply = accepted(&mut engine, &incomplete);
    let fallback = ring_ids(&boot_reply, "out-a");
    assert_eq!(
        fallback.len(),
        1,
        "incomplete bootstrap mints the unbacked fallback singleton"
    );
    assert!(
        engine.world.settlement.native_map.is_empty(),
        "fallback row has no native backing before the first complete readback"
    );
    assert_eq!(
        view(&boot_reply, "out-a").as_deref(),
        Some(fallback[0].as_str())
    );
    assert!(boot_reply.native_creations.is_empty());

    let preview = engine.preview_selection(&WorldCommand::SelectTrailing {
        output: Some(OutputId("out-a".to_owned())),
    });
    assert!(
        matches!(preview, SelectionResolution::Unknown { .. }),
        "preview treats the unbacked fallback as unknown, got {preview:?}"
    );

    let report = command_at(
        &incomplete,
        2,
        WorldCommand::SelectTrailing {
            output: Some(OutputId("out-a".to_owned())),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 2),
        Some(CommandRejectKind::SelectionUnknown),
        "unbacked fallback trailing select refuses selection-unknown"
    );
    assert_eq!(
        ring_ids(&reply, "out-a"),
        fallback,
        "refusal mints no row and retains no command"
    );
    assert!(reply.transfers.is_empty(), "no flight retained");
    assert!(reply.native_creations.is_empty());

    // The first complete readback adopts two backed natives; the backed
    // empty trailing spare then reuses for both select and send exactly
    // as before the guard.
    let mut complete = report_at(&incomplete, 3);
    complete.inventory_complete = true;
    complete.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
    complete.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    complete.focused_global = "win-a".to_owned();
    complete.foreground_known = true;
    let adopted = accepted(&mut engine, &complete);
    let ring = ring_ids(&adopted, "out-a");
    assert_eq!(ring.len(), 2, "complete readback adopts both natives");
    assert!(
        engine
            .world
            .settlement
            .native_map
            .range(
                ("out-a".to_owned(), String::new())..=("out-a".to_owned(), "native-2".to_owned())
            )
            .count()
            >= 1,
        "adopted trailing spare is native-backed on out-a"
    );

    let report = command_at(
        &complete,
        4,
        WorldCommand::SelectTrailing {
            output: Some(OutputId("out-a".to_owned())),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 4),
        None,
        "backed trailing select accepted"
    );
    assert_eq!(view(&reply, "out-a").as_deref(), Some(ring[1].as_str()));
    assert_eq!(ring_ids(&reply, "out-a"), ring, "backed reuse mints no row");

    let send = WorldCommand::SendNumbered {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        source: SendSource::Explicit(OutputId("out-a".to_owned())),
        index: 0,
        follow: false,
    };
    let report = command_at(&complete, 5, send);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 5),
        None,
        "backed trailing send accepted"
    );
    assert!(
        reply
            .transfers
            .iter()
            .any(|t| t.target_workspace == ring[1] && matches!(t.kind, TransferKind::Window(_))),
        "backed send targets the adopted spare"
    );
    assert_eq!(ring_ids(&reply, "out-a"), ring);
}

#[test]
fn gn4_numbered_send_refuses_unbacked_trailing_reuse() {
    let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![host_fact("win-a", "out-a", "native-1", 8)],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2, "both observed natives adopted at boot");

    // The real bootstrap fallback has no homed mover before a complete
    // native readback. Stage a sendable mover first, then unback the empty
    // trailing row after convergence so dispatch can reach the Reuse arm.
    let staged_report = report_at(&base, 2);
    let observation = WorldEngine::capture_observation_v4(&staged_report);
    engine.tx(|tx| tx.ingest_staged_intent(&observation));
    engine.tx(|tx| tx.stage_facts_v4(&staged_report));
    engine.tx(|tx| tx.converge_logical_pre());
    engine.tx(|tx| tx.build_staged_domains());
    engine
        .world
        .settlement
        .native_map
        .retain(|_, logical| logical != &ring[1]);

    // Without the guard, following the sole mover to its adjacent spare
    // returns NoEffect before any downstream missing-binding refusal.
    let send = WorldCommand::SendNumbered {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        source: SendSource::Explicit(OutputId("out-a".to_owned())),
        index: 0,
        follow: true,
    };
    let issue = crate::world_engine::EventIssue {
        owner: crate::ids::OwnerId::parse("adapter-1").expect("owner"),
        correlation: crate::ids::CorrelationId::parse(&staged_report.request_id)
            .expect("correlation"),
    };
    let applied = engine.tx(|tx| {
        tx.execute_command(
            &issue,
            2,
            &send,
            &std::collections::BTreeSet::new(),
            None,
            None,
        )
    });
    assert!(
        matches!(
            applied,
            crate::world_commands::CommandApplied::Rejected { kind, .. }
                if kind == crate::world_engine::KIND_SEND_TARGET
        ),
        "unbacked trailing Reuse refuses send-target"
    );
    assert!(
        engine.world.settlement.retained.is_empty(),
        "no flight retained"
    );
    assert_eq!(
        engine
            .world
            .workspace
            .mapping
            .get("out-a")
            .map(Vec::as_slice),
        Some(ring.as_slice()),
        "refusal mints no row"
    );
    assert_eq!(
        member_home(&engine, "win-a"),
        Some(("out-a".to_owned(), ring[0].clone())),
        "mover never left its source row"
    );
}

/// First complete non-empty readback after an unbacked-singleton boot:
/// both natives adopt, the singleton is backed or removed, and no
/// transfer survives (a select flight launched pre-readback retires
/// here; refused commands retained none). No native creation desire.
fn assert_singleton_adopted(
    engine: &mut WorldEngine,
    base: &WorldReportV4,
    singleton: &str,
    seq: u64,
) {
    let mut complete = report_at(base, seq);
    complete.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
    complete.windows = vec![
        host_fact("win-a", "out-a", "native-1", 8),
        host_fact("win-b", "out-a", "native-1", 60),
    ];
    let adopted = accepted(engine, &complete);
    let ring = ring_ids(&adopted, "out-a");
    assert_eq!(ring.len(), 2, "first complete readback adopts both natives");
    assert!(
        !ring.iter().any(|id| id == singleton)
            || engine
                .world
                .settlement
                .native_map
                .values()
                .any(|id| id == singleton),
        "bootstrap singleton backed or removed by adoption"
    );
    assert!(
        adopted.transfers.is_empty(),
        "no flight survives adoption: {:?}",
        adopted.transfers
    );
    assert!(adopted.native_creations.is_empty());
    assert_eq!(view(&adopted, "out-a").as_deref(), Some(ring[0].as_str()));
    assert_eq!(
        window_workspace(&adopted, "win-a").as_deref(),
        Some(ring[0].as_str()),
        "homed window lands on the adopted current row"
    );
}

#[test]
fn gn4_primary_only_unbacked_singleton_non_trailing_commands_and_adoption() {
    // Finding 4: before the first complete non-empty readback the
    // PrimaryOnly bootstrap singleton (unbacked, current view) can be
    // addressed by every non-trailing positional/explicit selection
    // and send variant plus `Focus`. Each runs on a fresh engine so a
    // retained flight cannot contaminate the next variant's outcome,
    // and each engine then proves the first complete readback adopts
    // real natives with the singleton backed or removed.
    //
    // Pre-binding windows carry no engine carrier (their native facts
    // are unmapped), so send/focus variants refuse window-unknown at
    // source resolution and never reach the singleton; selections
    // resolve to the singleton itself: explicit/numbered/relative
    // retain a view flight to it (accepted, no native creation), and
    // previous is a no-history no-op retaining nothing. Adoption
    // retires the select flights (asserted in the helper).
    let boot_singleton = || {
        let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
        let mut base = report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                host_fact("win-a", "out-a", "native-1", 8),
                host_fact("win-b", "out-a", "native-1", 60),
            ],
            vec![],
            "win-a",
            None,
            None,
        );
        base.primary_output = Some(OutputId("out-a".to_owned()));
        let boot_reply = accepted(&mut engine, &base);
        let ring = ring_ids(&boot_reply, "out-a");
        assert_eq!(ring.len(), 1, "empty initial readback mints one singleton");
        assert!(
            engine.world.settlement.native_map.is_empty(),
            "singleton is unbacked before the first complete readback"
        );
        assert!(boot_reply.native_creations.is_empty());
        assert!(boot_reply.transfers.is_empty());
        (engine, base, ring[0].clone())
    };
    let out = || Some(OutputId("out-a".to_owned()));
    let win_a = || WindowSubject::Window(WindowId("win-a".to_owned()));

    // Selection variants addressing the singleton by identity,
    // position, and wrap-around, plus previous-toggle without history.
    let select_labels = [
        "SelectWorkspace(singleton)",
        "SelectNumbered(1)",
        "SelectRelative(+1)",
        "SelectRelative(-1)",
        "SelectPrevious",
    ];
    for (kind, label) in select_labels.iter().enumerate() {
        let (mut engine, base, singleton) = boot_singleton();
        let command = match kind {
            0 => WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(singleton.clone()),
            },
            1 => WorldCommand::SelectNumbered {
                output: out(),
                index: 1,
            },
            2 => WorldCommand::SelectRelative {
                output: out(),
                delta: 1,
            },
            3 => WorldCommand::SelectRelative {
                output: out(),
                delta: -1,
            },
            _ => WorldCommand::SelectPrevious { output: out() },
        };
        let report = command_at(&base, 2, command);
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 2),
            None,
            "{label} accepted against the singleton"
        );
        if kind == select_labels.len() - 1 {
            assert!(
                reply.transfers.is_empty(),
                "{label} without history retains no flight"
            );
        } else {
            assert!(
                reply.transfers.iter().any(
                    |t| t.target_workspace == singleton && matches!(t.kind, TransferKind::View)
                ),
                "{label} retains only a view flight to the singleton: {:?}",
                reply.transfers
            );
        }
        assert!(
            reply.native_creations.is_empty(),
            "{label} launches no native creation"
        );
        assert!(
            reply.workspaces.iter().all(|row| row.existence),
            "{label} publishes no removal desire"
        );
        assert_eq!(ring_ids(&reply, "out-a"), vec![singleton.clone()]);
        assert_eq!(view(&reply, "out-a").as_deref(), Some(singleton.as_str()));
        assert_singleton_adopted(&mut engine, &base, &singleton, 3);
    }

    // Send/focus variants naming a singleton-homed window or the
    // singleton itself: all refuse at window resolution pre-binding,
    // retaining no flight and desiring no creation.
    let send_labels = [
        "Send(singleton)",
        "SendNumbered(1)",
        "SendRelative(+1)",
        "SendRelative(-1,follow)",
        "SendDirectional(Right)",
        "Focus(win-b)",
    ];
    for (kind, label) in send_labels.iter().enumerate() {
        let (mut engine, base, singleton) = boot_singleton();
        let command = match kind {
            0 => WorldCommand::Send {
                window: win_a(),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(singleton.clone()),
                follow: false,
            },
            1 => WorldCommand::SendNumbered {
                window: win_a(),
                source: SendSource::Explicit(OutputId("out-a".to_owned())),
                index: 1,
                follow: false,
            },
            2 => WorldCommand::SendRelative {
                window: win_a(),
                source: SendSource::Explicit(OutputId("out-a".to_owned())),
                delta: 1,
                follow: false,
            },
            3 => WorldCommand::SendRelative {
                window: win_a(),
                source: SendSource::Explicit(OutputId("out-a".to_owned())),
                delta: -1,
                follow: true,
            },
            4 => WorldCommand::SendDirectional {
                window: win_a(),
                direction: crate::directional::Direction::Right,
                follow: false,
            },
            _ => WorldCommand::Focus {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
            },
        };
        let expected = if kind == send_labels.len() - 1 {
            CommandRejectKind::FocusUnknown
        } else {
            CommandRejectKind::SendWindowUnknown
        };
        let report = command_at(&base, 2, command);
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 2),
            Some(expected),
            "{label} refuses before addressing the singleton"
        );
        assert!(
            reply.transfers.is_empty(),
            "{label} retains no flight: {:?}",
            reply.transfers
        );
        assert!(
            reply.native_creations.is_empty(),
            "{label} launches no native creation"
        );
        assert_eq!(ring_ids(&reply, "out-a"), vec![singleton.clone()]);
        assert_eq!(view(&reply, "out-a").as_deref(), Some(singleton.as_str()));
        assert_singleton_adopted(&mut engine, &base, &singleton, 3);
    }
}

#[test]
fn gn4_tail_discards_history_for_disconnected_output() {
    let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-a1", 8),
            host_fact("win-b", "out-b", "native-b1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-a1", "native-a2"], "native-a1"),
        obs("out-b", &["native-b1", "native-b2"], "native-b1"),
    ];
    base.primary_output = Some(OutputId("out-a".to_owned()));
    let boot_reply = accepted(&mut engine, &base);
    assert_eq!(ring_ids(&boot_reply, "out-a").len(), 2);
    assert_eq!(ring_ids(&boot_reply, "out-b").len(), 1);
    assert!(
        engine.world.workspace.history.baseline("out-a").is_some(),
        "out-a history primed at bootstrap"
    );

    // out-a disconnects: the tail discards its history and stale domains.
    // (Ring displacement itself is pre-convergence behaviour, outside
    // this tail's scope; only the history discard is asserted here.)
    let mut gone_output = report_at(&base, 2);
    gone_output.screens = vec![screen("out-b", 1920)];
    gone_output.windows = vec![host_fact("win-b", "out-b", "native-b1", 1928)];
    gone_output.native = vec![obs("out-b", &["native-b1"], "native-b1")];
    accepted(&mut engine, &gone_output);
    assert!(
        engine.world.workspace.history.baseline("out-a").is_none(),
        "disconnected output history discarded"
    );
    assert!(
        !engine
            .world
            .workspace
            .history
            .history_outputs()
            .iter()
            .any(|output| output == "out-a"),
        "out-a no longer carries any history entry"
    );
}

#[test]
fn gn4_rehandshake_toggle_replaces_generation() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let old_generation = boot_reply.core_generation.clone();

    let caps = HostCapabilities {
        host_owned: true,
        native_sticky: true,
        maximize: true,
        ..HostCapabilities::default()
    };
    let reply = engine.handshake(&handshake_req(caps));
    assert_eq!(reply.kind, None);
    let new_generation = reply.generation.expect("fresh generation");
    assert_ne!(new_generation, old_generation);

    // A report stamped with the old generation mismatches the new one.
    let mut stale = report_at(&base, 2);
    stale.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
    match engine.handle_report(&stale, &[]) {
        (WorldOutcome::Accepted(_), _) => panic!("stale generation accepted"),
        (WorldOutcome::Rejected { .. }, _) => {}
        (other, _) => panic!("expected rejected outcome, got {other:?}"),
    }
}

#[test]
fn gn4_superseded_predecessor_retires_on_vanish_without_retained_flight() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let mut base = boot();
    base.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    base.native = vec![obs(
        "out-a",
        &["native-1", "native-2", "native-3"],
        "native-1",
    )];
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 3);

    // Select the second workspace, then supersede it with a select of
    // the third: the second workspace's View flight becomes a
    // predecessor while the retained flight now targets the third.
    let report = select_at(&base, 2, &ring[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(has_transfer(&reply, &ring[1], &TransferKind::View));

    let report = select_at(&base, 3, &ring[2]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 3), None);
    assert!(has_transfer(&reply, &ring[2], &TransferKind::View));

    let output = OutputId("out-a".to_owned());
    assert!(
        engine
            .world
            .settlement
            .view_predecessors
            .get(&output)
            .is_some_and(|entries| entries
                .iter()
                .any(|entry| entry.target_workspace == ring[1])),
        "superseded second workspace retained as predecessor: {:?}",
        engine.world.settlement.view_predecessors
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(|transfer| transfer.target.target_workspace != ring[1]),
        "no retained flight targets the superseded workspace"
    );

    // Complete disappearance of the superseded workspace's native: the
    // prune removes its pair even though no retained flight targets it,
    // so the predecessor wedging the output must retire with it.
    let mut gone = report_at(&base, 4);
    gone.native = vec![obs("out-a", &["native-1", "native-3"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        vec![ring[0].clone(), ring[2].clone()]
    );
    assert!(
        !engine
            .world
            .settlement
            .view_predecessors
            .contains_key(&output),
        "pruned predecessor retired without a retained flight: {:?}",
        engine.world.settlement.view_predecessors
    );
    assert!(
        !engine.world.settlement.view_follows.contains_key(&output),
        "pruned follow retired alongside its predecessor list"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|transfer| transfer.target_workspace != ring[1]),
        "pruned workspace never republishes a transfer"
    );
}

fn deleted_desktop_report(
    base: &WorldReportV4,
    seq: u64,
    order: &[&str],
    current: &str,
) -> WorldReportV4 {
    let mut report = report_at(base, seq);
    report.native = vec![obs("out-a", order, current)];
    report
}

fn bound_logical_for(reply: &WorldReplyV4, native: &str) -> String {
    reply
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-a" && row.native_binding.as_deref() == Some(native))
        .map(|row| row.id.clone())
        .unwrap_or_else(|| panic!("{native} bound in {reply:?}"))
}

// Shown empty desktop deleted natively, no flight: echo adoption
// wins over the observed previous.
#[test]
fn gn4_deleted_shown_desktop_adopts_echo_not_previous() {
    let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
    let mut base = boot();
    base.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let first = accepted(
        &mut engine,
        &deleted_desktop_report(&base, 1, &["native-1", "native-2", "native-3"], "native-1"),
    );
    let n1 = bound_logical_for(&first, "native-1");
    let n2 = bound_logical_for(&first, "native-2");
    let _ = accepted(
        &mut engine,
        &deleted_desktop_report(&base, 2, &["native-1", "native-2", "native-3"], "native-2"),
    );
    let _ = accepted(
        &mut engine,
        &deleted_desktop_report(&base, 3, &["native-1", "native-2", "native-3"], "native-3"),
    );
    assert_eq!(
        engine.world.workspace.history.previous("out-a"),
        Some(n2.clone()),
        "precondition: observed previous is the second workspace"
    );
    let reply = accepted(
        &mut engine,
        &deleted_desktop_report(&base, 4, &["native-1", "native-2"], "native-1"),
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(n1.as_str()),
        "deleted shown desktop falls to the echo, not observed previous: {reply:?}"
    );
}

// Shown desktop deleted natively while a command select flight owns
// the output and targets the deleted row: the departed id lives in
// no ring, so the fallback keeps the ring head, not the observed
// previous (reconnect restore needs a reclaiming ring).
#[test]
fn gn4_deleted_flight_target_keeps_ring_head_fallback() {
    let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
    let mut base = boot();
    base.windows = vec![host_fact("win-a", "out-a", "native-2", 8)];
    let order4 = ["native-1", "native-2", "native-3", "native-4"];
    let first = accepted(
        &mut engine,
        &deleted_desktop_report(&base, 1, &order4, "native-2"),
    );
    let n1 = bound_logical_for(&first, "native-1");
    let n2 = bound_logical_for(&first, "native-2");
    let n3 = bound_logical_for(&first, "native-3");
    let n4 = bound_logical_for(&first, "native-4");
    let _ = accepted(
        &mut engine,
        &deleted_desktop_report(&base, 2, &order4, "native-3"),
    );
    let _ = accepted(
        &mut engine,
        &deleted_desktop_report(&base, 3, &order4, "native-4"),
    );
    assert_eq!(
        engine.world.workspace.history.previous("out-a"),
        Some(n3.clone()),
        "precondition: observed previous is the third workspace"
    );
    let mut cmd = deleted_desktop_report(&base, 4, &order4, "native-4");
    cmd.command_seq = Some(4);
    cmd.command = Some(WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: crate::directional::WorkspaceId(n1.clone()),
    });
    let issued = accepted(&mut engine, &cmd);
    assert!(
        issued.transfers.iter().any(|transfer| {
            transfer.target_output.0 == "out-a"
                && transfer.target_workspace == n1
                && matches!(transfer.kind, TransferKind::View)
        }),
        "select flight owns the output: {issued:?}"
    );
    let reply = accepted(
        &mut engine,
        &deleted_desktop_report(&base, 5, &["native-2", "native-3", "native-4"], "native-4"),
    );
    assert!(
        !ring_ids(&reply, "out-a").iter().any(|row| row == &n1),
        "deleted row pruned: {reply:?}"
    );
    let chosen = view(&reply, "out-a");
    assert_eq!(
        chosen.as_deref(),
        Some(n2.as_str()),
        "deleted flight target keeps the ring-head fallback (previous={n3}, echo={n4}): {reply:?}"
    );
}

#[test]
fn shared_roster_plan_focus_return_publishes_and_unrelated_publishes() {
    fn obs_n(output: &str, c1: u32, c2: u32) -> NativeObservation {
        let mut row = obs(output, &["native-1", "native-2"], "native-1");
        row.occupancy[0].count = Some(c1);
        row.occupancy[1].count = Some(c2);
        row
    }
    fn scr(output: &str, x: i32, serial: &str) -> crate::world_report::ScreenReport {
        let mut row = screen(output, x);
        row.identity.manufacturer = Some("Acme".to_owned());
        row.identity.model = Some(format!("{output}-model"));
        row.identity.serial = Some(serial.to_owned());
        row
    }
    // KDE shape: host-owned shared pager desktops, per-output selector
    // scope, equal native count on every output.
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: true,
            native_dynamic_roster: false,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            above: true,
            tiled_float_transfer: true,
            ..HostCapabilities::default()
        },
    )
    .expect("generation");
    let mut base = report_full(
        1,
        1,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![obs_n("out-a", 2, 0), obs_n("out-b", 2, 0)];
    let boot = accepted(&mut engine, &base);
    let ring_a = ring_ids(&boot, "out-a");
    let ring_b = ring_ids(&boot, "out-b");
    assert_eq!(ring_a.len(), 2);
    assert_eq!(ring_b.len(), 2);
    assert!(engine.desired_shared_roster_plan().is_none());
    // Disconnect out-b: win-b reports on the survivor, its displaced
    // units join out-a's ring, and a shared-roster plan goes pending
    // (member step for win-b plus an append slot).
    let mut disc = report_full(
        2,
        2,
        vec![scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![obs_n("out-a", 2, 0)];
    let disc_reply = accepted(&mut engine, &disc);
    assert_eq!(
        ring_ids(&disc_reply, "out-a"),
        vec![ring_a[0].clone(), ring_b[0].clone(), ring_b[1].clone()],
        "displaced units join the survivor ring"
    );
    assert!(
        engine.desired_shared_roster_plan().is_some(),
        "disconnect leaves a pending shared-roster plan"
    );
    let disc_plan_op = engine
        .desired_shared_roster_plan()
        .expect("disconnect plan")
        .operation_id
        .clone();
    // An unrelated explicit focus on the survivor publishes on the
    // ordinary lane while the plan is pending: never frozen into the
    // plan, so its readiness can never strand the plan's steps.
    let mut unrelated = disc.clone();
    unrelated.observation_seq = 3;
    unrelated.request_seq = 3;
    unrelated.request_id = "req-3".to_owned();
    unrelated.command_seq = Some(3);
    unrelated.command = Some(WorldCommand::Focus {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
    });
    let (reply3, settlements3) = accepted_with_settlements(&mut engine, &unrelated);
    assert_eq!(refusal(&settlements3, 3), None);
    let request3 = reply3
        .focus_request
        .expect("unrelated survivor focus publishes while plan pending");
    assert_eq!(
        request3.target,
        crate::world_report::FocusTarget::Window(WindowId("win-a".to_owned()))
    );
    assert_eq!(request3.output.0, "out-a");
    assert_eq!(request3.workspace, ring_a[0]);
    assert!(
        engine
            .desired_shared_roster_plan()
            .is_some_and(|plan| plan.focus.is_none()),
        "unrelated grant is not frozen into the pending plan"
    );
    // out-b returns under its physical identity while the disconnect
    // plan is still pending (no adapter readback has applied it, and
    // the real adapter sends no feedback for a plan whose witness
    // currents no longer match). The plan never started and the live
    // displays no longer match its baseline, so core releases it,
    // the returned window reclaims its unit with a native binding,
    // and the explicit focus publishes in the return reply instead
    // of being withheld for good.
    let mut ret = report_full(
        4,
        4,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        Some(4),
        Some(WorldCommand::Focus {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
        }),
    );
    ret.native = vec![obs_n("out-a", 2, 0), obs_n("out-b", 2, 0)];
    let (reply4, settlements4) = accepted_with_settlements(&mut engine, &ret);
    assert_eq!(refusal(&settlements4, 4), None);
    assert!(
        engine
            .desired_shared_roster_plan()
            .is_none_or(|plan| plan.operation_id != disc_plan_op),
        "never-started disconnect plan is released at the return: {:?}",
        engine.desired_shared_roster_plan()
    );
    let row_b = reply4
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("returned window row");
    assert_eq!(row_b.output.0, "out-b");
    assert_eq!(row_b.workspace, ring_b[0]);
    let bound_b = reply4
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b" && row.id == ring_b[0])
        .and_then(|row| row.native_binding.clone());
    assert!(
        bound_b.is_some(),
        "returned unit is bound on the returning display in the return reply: {:?}",
        reply4.workspaces
    );
    let request4 = reply4
        .focus_request
        .expect("focus for the returned window publishes at the return");
    assert_eq!(
        request4.target,
        crate::world_report::FocusTarget::Window(WindowId("win-b".to_owned()))
    );
    assert_eq!(request4.output.0, "out-b");
    assert_eq!(request4.workspace, ring_b[0]);
}

#[test]
fn shared_batched_focus_send_stay_cancels_pending_focus() {
    use crate::ids::{CorrelationId, OwnerId};
    use crate::world_report::BatchedCommand;
    // F1 production path: one batched report focuses win-b on ws-2 and
    // sends it to ws-1 without follow. The send's same-report plan
    // prunes ws-2 (projections [ws-1, ws-3]). User 2026-12-25: sending
    // the focused window away without following cancels any focus
    // still pending for it, so no grant naming ws-2 freezes into
    // plan.focus or publishes on the reply, the retained slot itself
    // is gone (not merely withheld), and the plan itself still forms.
    fn obs3(counts: [u32; 3]) -> NativeObservation {
        let mut row = obs("out-a", &["native-1", "native-2", "native-3"], "native-1");
        for (slot, count) in row.occupancy.iter_mut().zip(counts) {
            slot.count = Some(count);
        }
        row
    }
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: true,
            native_dynamic_roster: false,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            above: true,
            tiled_float_transfer: true,
            ..HostCapabilities::default()
        },
    )
    .expect("generation");
    let mut boot = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![obs3([1, 1, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 3, "boot ring: {ring:?}");
    assert!(engine.desired_shared_roster_plan().is_none());
    let mut batched = boot.clone();
    batched.observation_seq = 2;
    batched.request_seq = 2;
    batched.request_id = "req-2".to_owned();
    let issue = crate::world_engine::EventIssue {
        owner: OwnerId::parse("adapter-1").expect("owner"),
        correlation: CorrelationId::parse("req-2").expect("correlation"),
    };
    let queued = vec![
        BatchedCommand::new(
            2,
            WorldCommand::Focus {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
            },
        ),
        BatchedCommand::new(
            3,
            WorldCommand::Send {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(ring[0].clone()),
                follow: false,
            },
        ),
    ];
    let (outcome, settlements) = engine.handle_report_v4_batched(&batched, &issue, &queued);
    let reply = match outcome {
        crate::world_run_v4::V4RunOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted batch, got {other:?}"),
    };
    assert_eq!(refusal(&settlements, 2), None, "focus executes");
    assert_eq!(refusal(&settlements, 3), None, "send executes");
    let plan = engine
        .desired_shared_roster_plan()
        .expect("send creates a same-report shared-roster plan");
    assert_eq!(
        plan.projections.get(&OutputId("out-a".to_owned())).cloned(),
        Some(vec![ring[0].clone(), ring[2].clone()]),
        "plan prunes ws-2: {:?}",
        plan.projections
    );
    assert_eq!(
        plan.focus, None,
        "no focus grant freezes into the plan after the stay-send cancels it"
    );
    assert_eq!(
        reply.focus_request, None,
        "cancelled stay-send focus publishes no request"
    );
    assert!(
        engine.tx(|tx| tx.world.focus.pending_focus.is_none()),
        "the retained pending focus itself is cancelled by the stay-send"
    );
    assert_ne!(
        engine.tx(|tx| tx.world.focus.logical_focus_cursor.clone()),
        Some(WindowId("win-b".to_owned())),
        "the logical focus cursor stops naming the sent-away window"
    );
}

#[test]
fn returning_display_seeding_claims_one_owned_workspace_once() {
    // One owned workspace's windows report on two natives of the
    // returning display: the displaced seeding must claim the
    // workspace for the first native only, so the ring names it once
    // and the second native falls through to the unbound fill.
    fn obs_n(out: &str, counts: [u32; 2]) -> NativeObservation {
        let mut row = obs(out, &["native-1", "native-2"], "native-1");
        row.occupancy[0].count = Some(counts[0]);
        row.occupancy[1].count = Some(counts[1]);
        row
    }
    fn scr(out: &str, x: i32, serial: &str) -> crate::world_report::ScreenReport {
        let mut row = screen(out, x);
        row.identity.manufacturer = Some("Acme".to_owned());
        row.identity.model = Some(format!("{out}-model"));
        row.identity.serial = Some(serial.to_owned());
        row
    }
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: true,
            native_dynamic_roster: false,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            above: true,
            tiled_float_transfer: true,
            ..HostCapabilities::default()
        },
    )
    .expect("generation");
    let mut boot = report_full(
        1,
        1,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-c", "out-b", "native-1", 1980),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![obs_n("out-a", [3, 0]), obs_n("out-b", [3, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_b = ring_ids(&boot_reply, "out-b");
    assert!(ring_b.len() >= 2, "boot out-b ring: {ring_b:?}");
    assert!(engine.desired_shared_roster_plan().is_none());
    let mut disc = report_full(
        2,
        2,
        vec![scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
            host_fact("win-c", "out-a", "native-1", 112),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![obs_n("out-a", [3, 0])];
    accepted(&mut engine, &disc);
    assert!(engine.desired_shared_roster_plan().is_some());
    // Return: win-b and win-c share the one owned workspace but report
    // on different natives of the returning display.
    let mut back = report_full(
        3,
        3,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-c", "out-b", "native-2", 1980),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    back.native = vec![obs_n("out-a", [2, 1]), obs_n("out-b", [2, 1])];
    let back_reply = accepted(&mut engine, &back);
    let ring = ring_ids(&back_reply, "out-b");
    assert_eq!(
        ring.iter().filter(|id| **id == ring_b[0]).count(),
        1,
        "owned workspace names once on the returning ring: {ring:?}"
    );
    let mut deduped = ring.clone();
    deduped.sort();
    deduped.dedup();
    assert_eq!(
        ring.len(),
        deduped.len(),
        "no workspace named twice: {ring:?}"
    );
    // Seeding really ran: the claimed workspace is bound to native-1
    // on the returning display (without seeding the ring gains the id
    // unbound and this assertion fails).
    let bound = back_reply
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b" && row.id == ring_b[0])
        .and_then(|row| row.native_binding.clone());
    assert_eq!(
        bound.as_deref(),
        Some("native-1"),
        "owned workspace seeded onto native-1: {:?}",
        back_reply.workspaces
    );
}

#[test]
fn returning_display_seeding_keeps_second_owned_workspace() {
    // Two different owned workspaces' windows report on one native of
    // the returning display. Seeding claims only the first fact's
    // workspace for that native, but the second workspace must stay
    // separate (docs/decisions/workspaces.md: displaced layouts are
    // never merged, and returning workspaces go back with their
    // then-current contents): its member keeps a return transfer to
    // its own workspace instead of adopting the seeded native's id.
    fn obs_n(out: &str, counts: [u32; 3]) -> NativeObservation {
        let mut row = obs(out, &["native-1", "native-2", "native-3"], "native-1");
        for (slot, count) in row.occupancy.iter_mut().zip(counts) {
            slot.count = Some(count);
        }
        row
    }
    fn scr(out: &str, x: i32, serial: &str) -> crate::world_report::ScreenReport {
        let mut row = screen(out, x);
        row.identity.manufacturer = Some("Acme".to_owned());
        row.identity.model = Some(format!("{out}-model"));
        row.identity.serial = Some(serial.to_owned());
        row
    }
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: true,
            native_dynamic_roster: false,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            above: true,
            tiled_float_transfer: true,
            ..HostCapabilities::default()
        },
    )
    .expect("generation");
    let mut boot = report_full(
        1,
        1,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-d", "out-b", "native-2", 1980),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![obs_n("out-a", [2, 1, 0]), obs_n("out-b", [2, 1, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_b = ring_ids(&boot_reply, "out-b");
    assert!(ring_b.len() >= 2, "boot out-b ring: {ring_b:?}");
    assert!(engine.desired_shared_roster_plan().is_none());
    let mut disc = report_full(
        2,
        2,
        vec![scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
            host_fact("win-d", "out-a", "native-1", 112),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![obs_n("out-a", [3, 0, 0])];
    accepted(&mut engine, &disc);
    assert!(engine.desired_shared_roster_plan().is_some());
    let mut back = report_full(
        3,
        3,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-d", "out-b", "native-1", 1980),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    back.native = vec![obs_n("out-a", [3, 0, 0]), obs_n("out-b", [3, 0, 0])];
    let back_reply = accepted(&mut engine, &back);
    let ring = ring_ids(&back_reply, "out-b");
    // Both owned workspaces survive on the returning ring: the
    // seeded native-1 claim names b0 once, and b1 (whose member
    // reported on the same native) is kept by its return transfer
    // instead of being merged into b0.
    assert_eq!(
        ring.iter().filter(|id| **id == ring_b[0]).count(),
        1,
        "first claimed workspace survives once: {ring:?}"
    );
    assert_eq!(
        ring.iter().filter(|id| **id == ring_b[1]).count(),
        1,
        "second owned workspace survives on the returning ring: {ring:?}"
    );
    assert_eq!(
        member_home(&engine, "win-d"),
        Some(("out-b".to_owned(), ring_b[1].clone())),
        "second window stays in its own workspace"
    );
    assert_eq!(
        member_home(&engine, "win-b"),
        Some(("out-b".to_owned(), ring_b[0].clone())),
        "first window stays in its own workspace"
    );
    let mut deduped = ring.clone();
    deduped.sort();
    deduped.dedup();
    assert_eq!(
        ring.len(),
        deduped.len(),
        "no workspace named twice: {ring:?}"
    );
}

#[test]
fn shared_roster_release_after_unproved_dispatch_replans_from_facts() {
    // The adapter ran one member move (win-b already reports on the
    // plan's target native) but returned no feedback, then the display
    // returns unchanged. Release must replan from live facts: no extra
    // desktop is created and win-b is not moved again.
    fn obs_n(out: &str, counts: [u32; 2]) -> NativeObservation {
        let mut row = obs(out, &["native-1", "native-2"], "native-1");
        row.occupancy[0].count = Some(counts[0]);
        row.occupancy[1].count = Some(counts[1]);
        row
    }
    fn scr(out: &str, x: i32, serial: &str) -> crate::world_report::ScreenReport {
        let mut row = screen(out, x);
        row.identity.manufacturer = Some("Acme".to_owned());
        row.identity.model = Some(format!("{out}-model"));
        row.identity.serial = Some(serial.to_owned());
        row
    }
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: true,
            native_dynamic_roster: false,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            above: true,
            tiled_float_transfer: true,
            ..HostCapabilities::default()
        },
    )
    .expect("generation");
    let mut boot = report_full(
        1,
        1,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![obs_n("out-a", [2, 0]), obs_n("out-b", [2, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let home_b = ring_ids(&boot_reply, "out-b")[0].clone();
    assert!(engine.desired_shared_roster_plan().is_none());
    let mut disc = report_full(
        2,
        2,
        vec![scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![obs_n("out-a", [2, 0])];
    accepted(&mut engine, &disc);
    let pending = engine
        .desired_shared_roster_plan()
        .expect("disconnect plan is pending");
    assert!(
        pending
            .members
            .iter()
            .any(|member| member.window.0 == "win-b"),
        "disconnect plan moves win-b: {:?}",
        pending.members
    );
    // Unproved dispatch: win-b already reports on native-2; no
    // feedback was sent, so the plan still pends.
    let mut moved = report_full(
        3,
        3,
        vec![scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    moved.native = vec![obs_n("out-a", [1, 1])];
    accepted(&mut engine, &moved);
    assert!(
        engine.desired_shared_roster_plan().is_some(),
        "plan still pends without feedback"
    );
    // The display returns; win-b reports home again.
    let mut back = report_full(
        4,
        4,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    back.native = vec![obs_n("out-a", [2, 0]), obs_n("out-b", [2, 0])];
    let back_reply = accepted(&mut engine, &back);
    assert!(
        back_reply.native_creations.is_empty(),
        "no extra desktop on release: {:?}",
        back_reply.native_creations
    );
    if let Some(plan) = engine.desired_shared_roster_plan() {
        assert!(
            !plan.members.iter().any(|member| member.window.0 == "win-b"),
            "win-b is not moved again after release: {:?}",
            plan.members
        );
    }
    assert_eq!(
        member_home(&engine, "win-b"),
        Some(("out-b".to_owned(), home_b)),
        "win-b is home on the returned display"
    );
}

/// Five-report variant of the test above: the disconnect plan
/// settles first (report 3 actuates it), then an unrelated plan
/// goes pending (report 4: win-c takes the last workspace), then
/// out-b returns with an explicit focus in the same report
/// (report 5). The unrelated plan never names win-b or out-b, but
/// its baseline names only out-a, so the return strands it: the
/// real adapter spends nothing and reports nothing when its
/// witness stops matching. Core releases the never-started plan
/// at the return, binds b0 from its displaced unit, and publishes
/// the grant in that same reply; report 6 (no feedback at all,
/// the real adapter shape) publishes it again.
#[test]
fn shared_roster_unrelated_plan_gates_return_focus_until_settled() {
    use crate::world_roster::{
        NativeHome, RosterFeedback, RosterReadback, RosterSlot, RosterStepFeedback,
        RosterStepStatus, SharedRosterPlan,
    };

    fn obs_counts(output: &str, order: &[&str], counts: &[u32]) -> NativeObservation {
        let mut row = obs(output, order, "native-1");
        for (slot, count) in row.occupancy.iter_mut().zip(counts) {
            slot.count = Some(*count);
        }
        row
    }
    fn scr(output: &str, x: i32, serial: &str) -> crate::world_report::ScreenReport {
        let mut row = screen(output, x);
        row.identity.manufacturer = Some("Acme".to_owned());
        row.identity.model = Some(format!("{output}-model"));
        row.identity.serial = Some(serial.to_owned());
        row
    }
    fn exact_feedback(plan: &SharedRosterPlan, appended_ids: &[&str]) -> RosterFeedback {
        let mut order = plan.baseline.native_order.clone();
        let mut appended = std::collections::BTreeMap::new();
        let mut steps = std::collections::BTreeMap::new();
        let mut append_iter = appended_ids.iter();
        for slot in &plan.slots {
            if let RosterSlot::Append(step) = slot {
                let native = (*append_iter.next().expect("appended id")).to_owned();
                let before = order.clone();
                order.push(native.clone());
                appended.insert(step.clone(), native);
                steps.insert(
                    step.clone(),
                    RosterStepFeedback {
                        status: RosterStepStatus::Appended,
                        before: Some(RosterReadback::Order(before)),
                        after: Some(RosterReadback::Order(order.clone())),
                    },
                );
            }
        }
        let resolve = |slot: &RosterSlot| match slot {
            RosterSlot::Existing(native) => native.clone(),
            RosterSlot::Append(step) => appended[step].clone(),
        };
        for member in &plan.members {
            steps.insert(
                member.step_id.clone(),
                RosterStepFeedback {
                    status: RosterStepStatus::Applied,
                    before: Some(RosterReadback::Home(member.before.clone())),
                    after: Some(RosterReadback::Home(NativeHome {
                        output: member.output.clone(),
                        native: resolve(&member.target),
                    })),
                },
            );
        }
        for view in &plan.views {
            steps.insert(
                view.step_id.clone(),
                RosterStepFeedback {
                    status: RosterStepStatus::Applied,
                    before: Some(RosterReadback::Current(view.before.clone())),
                    after: Some(RosterReadback::Current(resolve(&view.target))),
                },
            );
        }
        for removal in &plan.removals {
            let before = order.clone();
            order.retain(|id| id != &removal.native);
            steps.insert(
                removal.step_id.clone(),
                RosterStepFeedback {
                    status: RosterStepStatus::Applied,
                    before: Some(RosterReadback::Order(before)),
                    after: Some(RosterReadback::Order(order.clone())),
                },
            );
        }
        RosterFeedback {
            operation_id: plan.operation_id.clone(),
            generation: plan.generation.clone(),
            revision: plan.revision,
            steps,
        }
    }
    fn accepted_feedback(
        engine: &mut WorldEngine,
        report: &WorldReportV4,
        feedback: &RosterFeedback,
    ) -> WorldReplyV4 {
        let run = engine
            .handle_report_with_roster_feedback_and_prepare(
                report,
                &[],
                &crate::world_admit_v4::StructuralCoreAdmissionGate,
                feedback,
                |_| Ok::<(), std::convert::Infallible>(()),
            )
            .unwrap_or_else(|e| match e {});
        match run.outcome {
            WorldOutcome::Accepted(reply) => reply,
            other => panic!("expected accepted, got {other:?}"),
        }
    }

    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: true,
            native_dynamic_roster: false,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            above: true,
            tiled_float_transfer: true,
            ..HostCapabilities::default()
        },
    )
    .expect("generation");

    // Report 1: boot both outputs, one window each on native-1.
    let mut base = report_full(
        1,
        1,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs_counts("out-a", &["native-1", "native-2"], &[2, 0]),
        obs_counts("out-b", &["native-1", "native-2"], &[2, 0]),
    ];
    let boot = accepted(&mut engine, &base);
    let ring_a = ring_ids(&boot, "out-a");
    let ring_b = ring_ids(&boot, "out-b");
    assert_eq!(ring_a.len(), 2);
    assert_eq!(ring_b.len(), 2);
    assert!(engine.desired_shared_roster_plan().is_none());

    // Report 2: out-b unplugs; win-b reports on the survivor.
    let mut disc = report_full(
        2,
        2,
        vec![scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![obs_counts("out-a", &["native-1", "native-2"], &[2, 0])];
    let _disc_reply = accepted(&mut engine, &disc);
    let disc_plan = engine
        .desired_shared_roster_plan()
        .expect("disconnect plan pending")
        .clone();
    assert!(
        disc_plan
            .members
            .iter()
            .any(|member| member.window.0 == "win-b"),
        "disconnect plan moves win-b: {disc_plan:?}"
    );

    // Report 3: KWin actuates the disconnect plan; it settles.
    let mut applied = report_full(
        3,
        3,
        vec![scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    applied.native = vec![obs_counts(
        "out-a",
        &["native-1", "native-2", "native-3"],
        &[1, 1, 0],
    )];
    let _applied_reply = accepted_feedback(
        &mut engine,
        &applied,
        &exact_feedback(&disc_plan, &["native-3"]),
    );
    assert!(
        engine.desired_shared_roster_plan().is_none(),
        "disconnect plan settled in report 3"
    );
    let settled = engine
        .settled_shared_roster()
        .expect("settled roster after report 3");
    assert_eq!(
        settled.projections.get(&OutputId("out-a".to_owned())),
        Some(&vec![
            ring_a[0].clone(),
            ring_b[0].clone(),
            ring_b[1].clone()
        ]),
        "settled survivor projection after report 3"
    );

    // Report 4: win-c opens on native-3 (b1); an unrelated plan
    // appends native-4 without naming win-b or out-b.
    let mut opened = report_full(
        4,
        4,
        vec![scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
            host_fact("win-c", "out-a", "native-3", 120),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    opened.native = vec![obs_counts(
        "out-a",
        &["native-1", "native-2", "native-3"],
        &[1, 1, 1],
    )];
    let _opened_reply = accepted(&mut engine, &opened);
    let unrelated_plan = engine
        .desired_shared_roster_plan()
        .expect("unrelated plan pending after report 4")
        .clone();
    assert!(
        unrelated_plan
            .members
            .iter()
            .all(|member| member.window.0 != "win-b")
            && unrelated_plan.views.is_empty()
            && !unrelated_plan
                .projections
                .contains_key(&OutputId("out-b".to_owned())),
        "report 4 plan is unrelated to win-b/out-b: {unrelated_plan:?}"
    );

    // Report 5: out-b returns, win-b reports on it, and the user
    // focuses win-b in the same report.
    let mut ret = report_full(
        5,
        5,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-2", 1928),
            host_fact("win-c", "out-a", "native-3", 120),
        ],
        vec![],
        "win-a",
        Some(5),
        Some(WorldCommand::Focus {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
        }),
    );
    ret.native = vec![
        obs_counts("out-a", &["native-1", "native-2", "native-3"], &[1, 1, 1]),
        obs_counts("out-b", &["native-1", "native-2", "native-3"], &[1, 1, 1]),
    ];
    let (reply5, settlements5) = accepted_with_settlements(&mut engine, &ret);
    assert_eq!(refusal(&settlements5, 5), None);
    // The topology changed under the unrelated plan (out-b returned
    // while its baseline named only out-a) and no step of it was ever
    // proved, so core releases it outright instead of stranding the
    // grant behind an epoch that can never prove: the real KWin
    // adapter spends no step and sends no feedback when its witness
    // currents stop matching the plan (preflight stop, empty steps),
    // so waiting for a refusal or a proof would wait forever. Any
    // plan desired now is a fresh one replanned from live state.
    assert!(
        engine
            .desired_shared_roster_plan()
            .is_none_or(|plan| plan.operation_id != unrelated_plan.operation_id),
        "never-started unrelated plan is released at the return: {:?}",
        engine.desired_shared_roster_plan()
    );
    let row_b = reply5
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("returned window row");
    assert_eq!(row_b.output.0, "out-b");
    assert_eq!(row_b.workspace, ring_b[0]);
    let bound_b0_5 = reply5
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b" && row.id == ring_b[0])
        .and_then(|row| row.native_binding.clone());
    assert!(
        bound_b0_5.is_some(),
        "b0 is bound on the returning display in the return reply: {:?}",
        reply5.workspaces
    );
    let request5 = reply5
        .focus_request
        .expect("focus for win-b publishes at the return once the stale plan is released");
    assert_eq!(
        request5.target,
        crate::world_report::FocusTarget::Window(WindowId("win-b".to_owned()))
    );
    assert_eq!(request5.output.0, "out-b");
    assert_eq!(request5.workspace, ring_b[0]);

    // Report 6: the same observation with NO roster feedback at all.
    // That is the real adapter output for report 5's plan: KWin's
    // `applyWorldRoster` witness check fails on the returned display
    // before any step spends, so its feedback is null and the entry
    // omits `rosterFeedback` from the next report. Core must not
    // need a fabricated refusal to make progress.
    let mut settled_report = ret.clone();
    settled_report.command_seq = None;
    settled_report.command = None;
    settled_report.observation_seq = 6;
    settled_report.request_seq = 6;
    settled_report.request_id = "req-6".to_owned();
    settled_report.native = vec![
        obs_counts("out-a", &["native-1", "native-2", "native-3"], &[1, 1, 1]),
        obs_counts("out-b", &["native-1", "native-2", "native-3"], &[1, 1, 1]),
    ];
    let reply6 = accepted(&mut engine, &settled_report);
    let bound_b0 = reply6
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b" && row.id == ring_b[0])
        .and_then(|row| row.native_binding.clone());
    assert!(
        bound_b0.is_some(),
        "b0 is bound in the publication that carries the focus: {:?}",
        reply6.workspaces
    );
    let request6 = reply6
        .focus_request
        .expect("retained focus publishes once the epoch exits");
    assert_eq!(
        request6.target,
        crate::world_report::FocusTarget::Window(WindowId("win-b".to_owned()))
    );
    assert_eq!(request6.output.0, "out-b");
    assert_eq!(request6.workspace, ring_b[0]);
}

// --- Patch 5B regressions (external review of 8f05ef53) ---

fn p5b_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: true,
            native_dynamic_roster: false,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            above: true,
            tiled_float_transfer: true,
            ..HostCapabilities::default()
        },
    )
    .expect("generation")
}

fn p5b_scr(out: &str, x: i32, serial: &str) -> crate::world_report::ScreenReport {
    let mut row = screen(out, x);
    row.identity.manufacturer = Some("Acme".to_owned());
    row.identity.model = Some(format!("{out}-model"));
    row.identity.serial = Some(serial.to_owned());
    row
}

fn p5b_obs(out: &str, counts: [u32; 2]) -> NativeObservation {
    let mut row = obs(out, &["native-1", "native-2"], "native-1");
    row.occupancy[0].count = Some(counts[0]);
    row.occupancy[1].count = Some(counts[1]);
    row
}

fn p5b_feedback(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    feedback: &crate::world_roster::RosterFeedback,
) -> WorldReplyV4 {
    let run = engine
        .handle_report_with_roster_feedback_and_prepare(
            report,
            &[],
            &crate::world_admit_v4::StructuralCoreAdmissionGate,
            feedback,
            |_| Ok::<(), std::convert::Infallible>(()),
        )
        .unwrap_or_else(|e| match e {});
    match run.outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn p5b_obs3(out: &str, counts: [u32; 3]) -> NativeObservation {
    let mut row = obs(out, &["native-1", "native-2", "native-3"], "native-1");
    for (slot, count) in row.occupancy.iter_mut().zip(counts) {
        slot.count = Some(count);
    }
    row
}

#[test]
fn unproved_plan_survives_transient_held_screen_and_incomplete_inventory() {
    // F2: a healthy pending plan baselined on {out-a, out-b} must not
    // be released when out-b is only transiently held (absent from
    // screens, present in held_screens) or when inventory is
    // incomplete. Release requires a complete report with no held
    // screens and at least one screen.
    use crate::world_report::{AuthorityScope, HeldScreenRow, RowDiagnostic, RowDiagnosticLane};
    let mut engine = p5b_engine();
    let facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-x", "out-a", "native-2", 60),
            host_fact("win-b", "out-b", "native-1", 1928),
        ]
    };
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        facts(),
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs3("out-a", [1, 1, 0]), p5b_obs3("out-b", [1, 0, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert!(
        engine.desired_shared_roster_plan().is_none(),
        "boot forms no plan"
    );
    // Report 2: explicit send creates a healthy pending plan.
    let mut send = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        facts(),
        vec![],
        "win-x",
        Some(2),
        Some(WorldCommand::Send {
            window: WindowSubject::Window(WindowId("win-x".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: crate::directional::WorkspaceId(ring_a[0].clone()),
            follow: false,
        }),
    );
    send.native = vec![p5b_obs3("out-a", [1, 1, 0]), p5b_obs3("out-b", [1, 0, 0])];
    accepted(&mut engine, &send);
    // Report 2b: the send lands (win-x factually on native-1); the
    // proved transfer prunes its old workspace and a shared-roster
    // plan goes pending with the send's transfer in transfer_ids.
    let mut landed = report_full(
        3,
        3,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-x", "out-a", "native-1", 60),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    landed.native = vec![p5b_obs3("out-a", [2, 0, 0]), p5b_obs3("out-b", [1, 0, 0])];
    accepted(&mut engine, &landed);
    let plan = engine
        .desired_shared_roster_plan()
        .expect("send plan pending")
        .clone();
    assert_eq!(
        plan.baseline_currents
            .keys()
            .map(|out| out.0.clone())
            .collect::<Vec<_>>(),
        vec!["out-a".to_owned(), "out-b".to_owned()],
        "plan baselined on both displays"
    );
    // Report 4: out-b transiently held/unreadable before feedback.
    let mut held = report_full(
        4,
        4,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-x", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    held.native = vec![p5b_obs3("out-a", [2, 0, 0])];
    held.held_screens = vec![HeldScreenRow {
        output: OutputId("out-b".to_owned()),
        ordinal: 1,
        diagnostic: RowDiagnostic {
            scope: AuthorityScope::Output(OutputId("out-b".to_owned())),
            row: RowDiagnosticLane::Screen,
            id: Some("out-b".to_owned()),
            kind: RowDiagnosticKind::Unreadable,
        },
    }];
    accepted(&mut engine, &held);
    assert_eq!(
        engine
            .desired_shared_roster_plan()
            .map(|plan| plan.operation_id.clone()),
        Some(plan.operation_id.clone()),
        "held screen does not release a healthy unproved plan"
    );
    // Report 5: inventory incomplete, out-b omitted.
    let mut gapped = held.clone();
    gapped.observation_seq = 5;
    gapped.request_seq = 5;
    gapped.request_id = "req-5".to_owned();
    gapped.held_screens = Vec::new();
    gapped.inventory_complete = false;
    accepted(&mut engine, &gapped);
    assert_eq!(
        engine
            .desired_shared_roster_plan()
            .map(|plan| plan.operation_id.clone()),
        Some(plan.operation_id.clone()),
        "incomplete inventory does not release a healthy unproved plan"
    );
}

#[test]
fn release_keeps_displaced_transfer_on_third_display() {
    // F3 variant A: out-b disconnects (policy transfer pending), then
    // an unrelated third display connects before the plan proves.
    // The displaced transfer is still valid (target live, source
    // still displaced), so release must keep it: win-b stays in its
    // own displaced workspace instead of merging into out-a's.
    let mut engine = p5b_engine();
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_b = ring_ids(&boot_reply, "out-b");
    let mut disc = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [2, 0])];
    accepted(&mut engine, &disc);
    assert!(
        engine.desired_shared_roster_plan().is_some(),
        "disconnect plan pending"
    );
    let mut third = report_full(
        3,
        3,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-c", 3840, "SN-C")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    third.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-c", [0, 0])];
    accepted(&mut engine, &third);
    assert_eq!(
        member_home(&engine, "win-b"),
        Some(("out-a".to_owned(), ring_b[0].clone())),
        "displaced window keeps its own workspace on an unrelated hotplug"
    );
}

#[test]
fn release_drops_reclaimed_displacement_policy_view_on_return() {
    // B4: out-b disconnects with win-b focused, minting a policy
    // displacement view (op-dpv-*) showing b0 on out-a beside the
    // member flight. Before the plan proves, out-b returns and the
    // topology release keeps both flights; return convergence then
    // reclaims b0 onto out-b, so the policy view targets a
    // workspace its output no longer rings. It must drop there:
    // republishing it stalls every later shared-roster plan.
    let mut engine = p5b_engine();
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_b = ring_ids(&boot_reply, "out-b");
    let mut disc = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-b",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [2, 0])];
    let disc_reply = accepted(&mut engine, &disc);
    let policy_view = disc_reply
        .transfers
        .iter()
        .find(|transfer| {
            matches!(transfer.kind, TransferKind::View)
                && transfer.operation_id.starts_with("op-dpv-")
        })
        .expect("displacement policy view minted at disconnect");
    assert_eq!(policy_view.target_output.0, "out-a");
    assert_eq!(policy_view.target_workspace, ring_b[0]);
    let plan1 = engine
        .desired_shared_roster_plan()
        .expect("disconnect plan pending")
        .clone();
    // Report 3: out-b returns before P1 proves; win-b is still
    // captured on out-a, so the return reclaims b0 off out-a while
    // the released policy view still targets it there.
    let mut back = report_full(
        3,
        3,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-b",
        None,
        None,
    );
    back.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    let back_reply = accepted(&mut engine, &back);
    assert!(
        back_reply
            .transfers
            .iter()
            .all(|transfer| !(matches!(transfer.kind, TransferKind::View)
                && transfer.target_output.0 == "out-a"
                && transfer.target_workspace == ring_b[0])),
        "reclaimed policy view must not republish on out-a: {:?}",
        back_reply.transfers
    );
    let plan2 = engine
        .desired_shared_roster_plan()
        .expect("replan forms once the reclaimed policy view drops");
    assert_ne!(plan2.operation_id, plan1.operation_id);
    assert_eq!(
        member_home(&engine, "win-b"),
        Some(("out-b".to_owned(), ring_b[0].clone())),
        "win-b is home on the returned display"
    );
}

#[test]
fn reclaimed_policy_view_held_until_complete_return_report() {
    // Finding 3 (first half): the reclaimed-view prune must run only
    // on a complete report. A return report whose inventory is
    // incomplete can transiently misstate the ring, so a still-valid
    // policy view must survive it; the next complete report prunes
    // it and planning resumes.
    let mut engine = p5b_engine();
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &boot);
    let mut disc = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-b",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [2, 0])];
    let disc_reply = accepted(&mut engine, &disc);
    let policy_op = disc_reply
        .transfers
        .iter()
        .find(|transfer| {
            matches!(transfer.kind, TransferKind::View)
                && transfer.operation_id.starts_with("op-dpv-")
        })
        .expect("displacement policy view minted at disconnect")
        .operation_id
        .clone();
    // Report 3: out-b returns, but the inventory is incomplete.
    let mut back = report_full(
        3,
        3,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-b",
        None,
        None,
    );
    back.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    back.inventory_complete = false;
    accepted(&mut engine, &back);
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|retained| retained.target.operation_id == policy_op),
        "incomplete evidence must not prune the still-valid policy view {policy_op}: {:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|retained| retained.target.operation_id.as_str())
            .collect::<Vec<_>>()
    );
    // Report 4: the same return, complete. The prune now runs.
    let mut complete = report_full(
        4,
        4,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-b",
        None,
        None,
    );
    complete.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &complete);
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(|retained| retained.target.operation_id != policy_op),
        "complete evidence prunes the reclaimed policy view {policy_op}"
    );
    assert!(
        engine.desired_shared_roster_plan().is_some(),
        "planning resumes once the reclaimed policy view drops on complete evidence"
    );
}

#[test]
fn release_drops_explicit_user_view_when_its_workspace_returns() {
    // Finding 2: an explicit user select (a production
    // SelectWorkspace command, minting a command view flight, not a
    // policy view) of the displaced workspace on out-a. When out-b
    // returns before that flight proves and reclaims the workspace
    // off out-a, the explicit view can never land there and must
    // drop exactly like a policy view: keeping it strands
    // shared-roster planning, which bails when a desired view is
    // not ringed on its output.
    let mut engine = p5b_engine();
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_b = ring_ids(&boot_reply, "out-b");
    // Disconnect with win-a (not win-b) focused: no policy view is
    // minted, win-b's workspace displaces onto out-a, and out-a
    // keeps showing its own workspace.
    let mut disc = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [2, 0])];
    let disc_reply = accepted(&mut engine, &disc);
    assert!(
        disc_reply.transfers.iter().all(|transfer| {
            !(matches!(transfer.kind, TransferKind::View)
                && transfer.operation_id.starts_with("op-dpv-"))
        }),
        "precondition: no policy view minted with win-b unfocused: {:?}",
        disc_reply.transfers
    );
    let plan1 = engine
        .desired_shared_roster_plan()
        .expect("disconnect plan pending")
        .clone();
    // Report 3: KWin actuates the disconnect plan (win-b lands on
    // native-2, the appended third desktop exists) and it settles
    // with exact feedback, leaving out-a showing its own workspace
    // with b0 displaced in its ring and nothing in flight.
    use crate::world_roster::{
        NativeHome, RosterFeedback, RosterReadback, RosterSlot, RosterStepFeedback,
        RosterStepStatus, SharedRosterPlan,
    };
    fn exact_feedback(plan: &SharedRosterPlan) -> RosterFeedback {
        let mut order = plan.baseline.native_order.clone();
        let mut appended = std::collections::BTreeMap::new();
        let mut steps = std::collections::BTreeMap::new();
        for slot in &plan.slots {
            if let RosterSlot::Append(step) = slot {
                let before = order.clone();
                order.push("native-3".to_owned());
                appended.insert(step.clone(), "native-3".to_owned());
                steps.insert(
                    step.clone(),
                    RosterStepFeedback {
                        status: RosterStepStatus::Appended,
                        before: Some(RosterReadback::Order(before)),
                        after: Some(RosterReadback::Order(order.clone())),
                    },
                );
            }
        }
        let resolve = |slot: &RosterSlot| match slot {
            RosterSlot::Existing(native) => native.clone(),
            RosterSlot::Append(step) => appended[step].clone(),
        };
        for member in &plan.members {
            steps.insert(
                member.step_id.clone(),
                RosterStepFeedback {
                    status: RosterStepStatus::Applied,
                    before: Some(RosterReadback::Home(member.before.clone())),
                    after: Some(RosterReadback::Home(NativeHome {
                        output: member.output.clone(),
                        native: resolve(&member.target),
                    })),
                },
            );
        }
        for view in &plan.views {
            steps.insert(
                view.step_id.clone(),
                RosterStepFeedback {
                    status: RosterStepStatus::Applied,
                    before: Some(RosterReadback::Current(view.before.clone())),
                    after: Some(RosterReadback::Current(resolve(&view.target))),
                },
            );
        }
        for removal in &plan.removals {
            let before = order.clone();
            order.retain(|id| id != &removal.native);
            steps.insert(
                removal.step_id.clone(),
                RosterStepFeedback {
                    status: RosterStepStatus::Applied,
                    before: Some(RosterReadback::Order(before)),
                    after: Some(RosterReadback::Order(order.clone())),
                },
            );
        }
        RosterFeedback {
            operation_id: plan.operation_id.clone(),
            generation: plan.generation.clone(),
            revision: plan.revision,
            steps,
        }
    }
    let mut applied = report_full(
        3,
        3,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    applied.native = vec![p5b_obs3("out-a", [1, 1, 0])];
    p5b_feedback(&mut engine, &applied, &exact_feedback(&plan1));
    assert!(
        engine.desired_shared_roster_plan().is_none(),
        "disconnect plan settled in report 3: {:?}",
        engine.desired_shared_roster_plan()
    );
    // Report 4: the user explicitly selects the displaced workspace
    // on out-a through the production command route.
    let mut select = report_full(
        4,
        4,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
        ],
        vec![],
        "win-a",
        Some(4),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(ring_b[0].clone()),
        }),
    );
    select.native = vec![p5b_obs3("out-a", [1, 1, 0])];
    let (_select_reply, select_settlements) = accepted_with_settlements(&mut engine, &select);
    assert_eq!(
        refusal(&select_settlements, 4),
        None,
        "explicit select of the displaced workspace is accepted: {select_settlements:?}"
    );
    let explicit_op = engine
        .world
        .settlement
        .retained
        .iter()
        .find(|retained| {
            matches!(retained.target.kind, TransferKind::View)
                && !retained.policy
                && retained.command_seq == Some(4)
                && retained.target.target_output.0 == "out-a"
                && retained.target.target_workspace == ring_b[0]
        })
        .expect("explicit select retains a command view flight")
        .target
        .operation_id
        .clone();
    assert!(
        !explicit_op.starts_with("op-dpv-"),
        "production select mints a command view, not a policy view: {explicit_op}"
    );
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained.target.operation_id == explicit_op
                && matches!(retained.target.kind, TransferKind::View)
        }),
        "precondition: explicit view retained: {:?}",
        engine.world.settlement.retained
    );
    // Report 5: out-b returns before the explicit flight proves.
    // Return convergence reclaims b0 onto out-b, off out-a's ring.
    let mut back = report_full(
        5,
        5,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    back.native = vec![p5b_obs3("out-a", [1, 1, 0]), p5b_obs3("out-b", [1, 1, 0])];
    let back_reply = accepted(&mut engine, &back);
    assert!(
        back_reply
            .transfers
            .iter()
            .all(|transfer| transfer.operation_id != explicit_op),
        "stranded explicit view must not republish on out-a: {:?}",
        back_reply.transfers
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(|retained| retained.target.operation_id != explicit_op),
        "explicit view drops when its workspace leaves its output"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != explicit_op),
        "explicit view binding retires with the flight: {:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        engine.desired_shared_roster_plan().is_some(),
        "planning continues once the stranded explicit view drops"
    );
    assert_eq!(
        member_home(&engine, "win-b"),
        Some(("out-b".to_owned(), ring_b[0].clone())),
        "win-b is home on the returned display"
    );
}

#[test]
fn reclaimed_prune_keeps_migration_refill_child_and_parent_focus() {
    // Blocking Finding 1: a paired migration refill child must be
    // left to its still-live Migration parent by the reclaimed-view
    // prune. On this host-owned shape (no shared roster) the
    // migration mints no selection binding or pending focus, so the
    // observable contract is the flight itself: when the child's
    // display leaves mid-migration the refill flight stays retained
    // for the parent to settle, instead of being pruned here.
    let mut engine = static_engine();
    let facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-m", "out-b", "native-1", 808),
        ]
    };
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 800, "SN-B")],
        facts(),
        vec![],
        "win-m",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [1, 0]), p5b_obs("out-b", [1, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert!(ring_a.len() >= 2, "source ring: {ring_a:?}");
    let migrating = ring_a[0].clone();
    // The refill child of the migration names the second workspace
    // on the source ring; the source display then leaves while the
    // parent is still live on the target.
    let refill = ring_a[1].clone();
    // Report 2: unchanged facts settle the boot epoch.
    let mut settle = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 800, "SN-B")],
        facts(),
        vec![],
        "win-m",
        None,
        None,
    );
    settle.native = vec![p5b_obs("out-a", [1, 0]), p5b_obs("out-b", [1, 0])];
    accepted(&mut engine, &settle);
    // Report 3: migrate win-a's workspace out-a -> out-b. The commit
    // retains the Migration parent plus its paired refill View child
    // on the source.
    let mut migrate = report_full(
        3,
        3,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 800, "SN-B")],
        facts(),
        vec![],
        "win-a",
        Some(10),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(migrating.clone()),
        }),
    );
    migrate.native = vec![p5b_obs("out-a", [1, 0]), p5b_obs("out-b", [1, 0])];
    let (_migrate_reply, settlements) = accepted_with_settlements(&mut engine, &migrate);
    assert_eq!(
        refusal(&settlements, 10),
        None,
        "migration accepted: {settlements:?}"
    );
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained.target.operation_id == "op-10-refill"
                && matches!(retained.target.kind, TransferKind::View)
                && retained.target.target_output.0 == "out-a"
                && retained.target.target_workspace == refill
                && retained.migration_parent_op.as_deref() == Some("op-10")
        }),
        "setup: paired refill child retained: {:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|retained| retained.target.operation_id.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained.target.operation_id == "op-10"
                && matches!(retained.target.kind, TransferKind::Migration)
        }),
        "setup: migration parent retained"
    );
    // Report 4: the source display leaves while the parent migration
    // is still in flight on live out-b.
    let mut ret = report_full(
        4,
        4,
        vec![p5b_scr("out-b", 800, "SN-B")],
        vec![
            host_fact("win-a", "out-b", "native-1", 920),
            host_fact("win-m", "out-b", "native-1", 808),
        ],
        vec![],
        "win-m",
        None,
        None,
    );
    ret.native = vec![p5b_obs("out-b", [2, 0])];
    let disc = ret;
    accepted(&mut engine, &disc);
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained.target.operation_id == "op-10-refill"
                && matches!(retained.target.kind, TransferKind::View)
        }),
        "paired refill child left to its live parent, not pruned: {:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|retained| retained.target.operation_id.as_str())
            .collect::<Vec<_>>()
    );
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained.target.operation_id == "op-10"
                && matches!(retained.target.kind, TransferKind::Migration)
        }),
        "parent migration still live after the source display leaves: {:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|retained| retained.target.operation_id.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn shared_per_output_select_flight_and_binding_survive_sibling_disconnect() {
    // In Shared mode one select retains one View per display under
    // one operation id, and shared rings stay unified across a
    // disconnect (converge never drops the departed display's ring),
    // so the live display's flight, its binding obligation, and the
    // pending focus survive a sibling disconnect and the switch
    // completes there.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_selector_scope: NativeSelectorScope::PerOutput,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("generation");
    let facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-a2", "out-a", "native-2", 60),
            host_fact("win-b", "out-b", "native-1", 808),
            host_fact("win-b2", "out-b", "native-2", 860),
        ]
    };
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 800, "SN-B")],
        facts(),
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [1, 1]), p5b_obs("out-b", [1, 1])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert!(ring_a.len() >= 2, "source ring: {ring_a:?}");
    let target = ring_a[1].clone();
    // Report 2: select the second workspace. One operation retains a
    // View per display.
    let mut select = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 800, "SN-B")],
        facts(),
        vec![],
        "win-a",
        Some(5),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(target.clone()),
        }),
    );
    select.native = vec![p5b_obs("out-a", [1, 1]), p5b_obs("out-b", [1, 1])];
    let (_reply, settlements) = accepted_with_settlements(&mut engine, &select);
    assert_eq!(
        refusal(&settlements, 5),
        None,
        "select accepted: {settlements:?}"
    );
    let view_flights = |engine: &WorldEngine| {
        engine
            .world
            .settlement
            .retained
            .iter()
            .filter(|retained| {
                retained.target.operation_id == "op-5"
                    && matches!(retained.target.kind, TransferKind::View)
            })
            .map(|retained| retained.target.target_output.0.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        view_flights(&engine),
        vec!["out-a".to_owned(), "out-b".to_owned()],
        "setup: one select retains one View per display"
    );
    assert!(
        engine.world.focus.pending_focus.is_some(),
        "setup: select mints pending focus"
    );
    // Report 3: out-b disconnects before the switch proves.
    let mut disc = report_full(
        3,
        3,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-a2", "out-a", "native-2", 60),
            host_fact("win-b", "out-a", "native-1", 116),
            host_fact("win-b2", "out-a", "native-2", 168),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [2, 2])];
    accepted(&mut engine, &disc);
    assert!(
        view_flights(&engine).contains(&"out-a".to_owned()),
        "live display's View flight survives the disconnect"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .any(|binding| binding.parent_op == "op-5"
                && binding
                    .view_targets
                    .contains_key(&OutputId("out-a".to_owned()))),
        "binding keeps the live display's obligation: {:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        engine.world.focus.pending_focus.is_some(),
        "pending focus survives on the live display"
    );
    // Report 4: the live display proves the switch (native-2 current,
    // its window focused); the switch and focus complete there.
    let mut proved = report_full(
        4,
        4,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-a2", "out-a", "native-2", 60),
            host_fact("win-b", "out-a", "native-1", 116),
            host_fact("win-b2", "out-a", "native-2", 168),
        ],
        vec![],
        "win-a2",
        None,
        None,
    );
    let mut proved_row = obs("out-a", &["native-1", "native-2"], "native-2");
    proved_row.occupancy[0].count = Some(2);
    proved_row.occupancy[1].count = Some(2);
    proved.native = vec![proved_row];
    let reply = accepted(&mut engine, &proved);
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(target.as_str()),
        "live display completes the switch"
    );
    assert!(
        !view_flights(&engine).contains(&"out-a".to_owned()),
        "completed switch retires the live display's View flight"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .any(|binding| binding.parent_op == "op-5"
                && binding
                    .view_targets
                    .contains_key(&OutputId("out-a".to_owned()))),
        "binding keeps the live display's obligation: {:?}",
        engine.world.settlement.retained_selection
    );
}

#[test]
fn release_keeps_explicit_send_on_unrelated_hotplug() {
    // F3 variant B: an explicit send sits in the pending plan's
    // transfer_ids; an unrelated display connects before feedback.
    // Source and target are both still live, so the send must
    // survive the release and ride the replanned reply.
    let mut engine = p5b_engine();
    let facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-x", "out-a", "native-2", 60),
            host_fact("win-b", "out-b", "native-1", 1928),
        ]
    };
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        facts(),
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs3("out-a", [1, 1, 0]), p5b_obs3("out-b", [1, 0, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert!(
        engine.desired_shared_roster_plan().is_none(),
        "boot forms no plan"
    );
    let mut send = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        facts(),
        vec![],
        "win-x",
        Some(2),
        Some(WorldCommand::Send {
            window: WindowSubject::Window(WindowId("win-x".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: crate::directional::WorkspaceId(ring_a[0].clone()),
            follow: false,
        }),
    );
    send.native = vec![p5b_obs3("out-a", [1, 1, 0]), p5b_obs3("out-b", [1, 0, 0])];
    let sent_reply = accepted(&mut engine, &send);
    assert!(
        has_transfer(
            &sent_reply,
            &ring_a[0],
            &TransferKind::Window(WindowId("win-x".to_owned()))
        ),
        "send transfer minted: {:?}",
        sent_reply.transfers
    );
    // Report 2b: the send lands (win-x factually on native-1); the
    // proved transfer prunes its old workspace and a shared-roster
    // plan goes pending with the send's transfer in transfer_ids.
    let mut landed = report_full(
        3,
        3,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-x", "out-a", "native-1", 60),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    landed.native = vec![p5b_obs3("out-a", [2, 0, 0]), p5b_obs3("out-b", [1, 0, 0])];
    accepted(&mut engine, &landed);
    assert!(
        engine.desired_shared_roster_plan().is_some(),
        "send plan pending"
    );
    let mut third = report_full(
        4,
        4,
        vec![
            p5b_scr("out-a", 0, "SN-A"),
            p5b_scr("out-b", 1920, "SN-B"),
            p5b_scr("out-c", 3840, "SN-C"),
        ],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-x", "out-a", "native-1", 60),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    third.native = vec![
        p5b_obs3("out-a", [2, 0, 0]),
        p5b_obs3("out-b", [1, 0, 0]),
        p5b_obs3("out-c", [0, 0, 0]),
    ];
    let reply3 = accepted(&mut engine, &third);
    let transfer = reply3
        .transfers
        .iter()
        .find(|transfer| matches!(&transfer.kind, TransferKind::Window(w) if w.0 == "win-x"))
        .expect("explicit send survives an unrelated hotplug release");
    assert_eq!(transfer.target_output.0, "out-a");
    assert_eq!(transfer.target_workspace, ring_a[0]);
}

#[test]
fn witness_refusal_replans_stuck_unstarted_plan() {
    // F1: P1's setter is still in flight when out-b returns; P1 is
    // released and P2 baselined on the pre-landing facts. The setter
    // then lands (win-b on native-2), so P2's witness can never
    // match and KWin stops at preflight. The adapter's structured
    // witness refusal (refused first step, no readbacks) must make
    // core release P2 and replan from the landed facts, not wedge.
    use crate::world_roster::{RosterFeedback, RosterStepFeedback, RosterStepStatus};
    let mut engine = p5b_engine();
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &boot);
    // Report 2: out-b disconnects; P1 pending, setter in flight.
    let mut disc = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [2, 0])];
    accepted(&mut engine, &disc);
    assert!(engine.desired_shared_roster_plan().is_some(), "P1 pending");
    // Report 3: unchanged facts, no feedback (setter still flying).
    let mut flying = disc.clone();
    flying.observation_seq = 3;
    flying.request_seq = 3;
    flying.request_id = "req-3".to_owned();
    accepted(&mut engine, &flying);
    // Report 4: out-b returns, win-b still captured at native-1.
    // P1 releases on the topology change; P2 baselines on these facts.
    let mut back = report_full(
        4,
        4,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    back.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &back);
    let plan2 = engine
        .desired_shared_roster_plan()
        .expect("P2 replanned at the return")
        .clone();
    let step2 = plan2
        .members
        .iter()
        .find(|member| member.window.0 == "win-b")
        .map(|member| member.step_id.clone())
        .or_else(|| plan2.members.first().map(|member| member.step_id.clone()))
        .expect("P2 has a win-b member step");
    // Report 5: P1's setter lands (win-b on native-2); KWin reports
    // the structured witness refusal for P2 instead of feedback.
    let mut landed = report_full(
        5,
        5,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    landed.native = vec![p5b_obs("out-a", [1, 1]), p5b_obs("out-b", [1, 1])];
    let refusal = RosterFeedback {
        operation_id: plan2.operation_id.clone(),
        generation: plan2.generation.clone(),
        revision: plan2.revision,
        steps: std::collections::BTreeMap::from([(
            step2,
            RosterStepFeedback {
                status: RosterStepStatus::Refused,
                before: None,
                after: None,
            },
        )]),
    };
    p5b_feedback(&mut engine, &landed, &refusal);
    let plan3 = engine
        .desired_shared_roster_plan()
        .expect("stuck P2 is replanned from the landed facts, not wedged")
        .clone();
    assert_ne!(
        plan3.operation_id, plan2.operation_id,
        "P2 released on the witness refusal"
    );
    let member3 = plan3
        .members
        .iter()
        .find(|member| member.window.0 == "win-b")
        .expect("replanned plan still carries win-b home");
    assert_eq!(
        member3.before.native, "native-2",
        "replan baselines on the landed fact: {:?}",
        plan3.members
    );
    // Report 6: steady facts, no feedback. The replanned plan must
    // not loop-release: it stays pending as the same operation.
    let mut steady = landed.clone();
    steady.observation_seq = 6;
    steady.request_seq = 6;
    steady.request_id = "req-6".to_owned();
    accepted(&mut engine, &steady);
    assert_eq!(
        engine
            .desired_shared_roster_plan()
            .map(|plan| plan.operation_id.clone()),
        Some(plan3.operation_id.clone()),
        "steady state does not re-trigger release"
    );
}

#[test]
fn witness_refusal_replans_when_occupant_closed() {
    // F1: P1's setter is still in flight when out-b returns; P1 is
    // released and P2 baselined on the pre-landing facts. The setter
    // then lands (win-b on native-2), so P2's witness can never
    // match and KWin stops at preflight. The adapter's structured
    // witness refusal (refused first step, no readbacks) must make
    // core release P2 and replan from the landed facts, not wedge.
    use crate::world_roster::{RosterFeedback, RosterStepFeedback, RosterStepStatus};
    let mut engine = p5b_engine();
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &boot);
    // Report 2: out-b disconnects; P1 pending, setter in flight.
    let mut disc = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [2, 0])];
    accepted(&mut engine, &disc);
    assert!(engine.desired_shared_roster_plan().is_some(), "P1 pending");
    // Report 3: unchanged facts, no feedback (setter still flying).
    let mut flying = disc.clone();
    flying.observation_seq = 3;
    flying.request_seq = 3;
    flying.request_id = "req-3".to_owned();
    accepted(&mut engine, &flying);
    // Report 4: out-b returns, win-b still captured at native-1.
    // P1 releases on the topology change; P2 baselines on these facts.
    let mut back = report_full(
        4,
        4,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    back.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &back);
    let plan2 = engine
        .desired_shared_roster_plan()
        .expect("P2 replanned at the return")
        .clone();
    let step2 = plan2
        .members
        .iter()
        .find(|member| member.window.0 == "win-b")
        .map(|member| member.step_id.clone())
        .or_else(|| plan2.members.first().map(|member| member.step_id.clone()))
        .expect("P2 has a win-b member step");
    // Report 5: P1's setter lands (win-b on native-2) and win-a
    // (a non-mover baseline occupant) has closed; KWin reports the
    // structured witness refusal for P2 instead of feedback. A
    // closed occupant is known-gone, not unreadable, so it must not
    // block the witness release.
    let mut landed = report_full(
        5,
        5,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![host_fact("win-b", "out-a", "native-2", 60)],
        vec![],
        "",
        None,
        None,
    );
    landed.closed = vec![WindowId("win-a".to_owned())];
    landed.native = vec![p5b_obs("out-a", [0, 1]), p5b_obs("out-b", [1, 1])];
    let refusal = RosterFeedback {
        operation_id: plan2.operation_id.clone(),
        generation: plan2.generation.clone(),
        revision: plan2.revision,
        steps: std::collections::BTreeMap::from([(
            step2,
            RosterStepFeedback {
                status: RosterStepStatus::Refused,
                before: None,
                after: None,
            },
        )]),
    };
    p5b_feedback(&mut engine, &landed, &refusal);
    assert!(
        engine
            .world
            .settlement
            .shared_roster
            .pending_plan()
            .is_none_or(|plan| plan.operation_id != plan2.operation_id),
        "closed occupant does not wedge P2: {:?}",
        engine.world.settlement.shared_roster.pending_plan()
    );
    // P2 released on the witness refusal despite the closed
    // occupant. The replan may legitimately be empty (win-b already
    // sits on its landed slot); if a plan exists it is fresh and
    // baselines on the landed fact.
    if let Some(plan3) = engine.desired_shared_roster_plan() {
        assert_ne!(
            plan3.operation_id, plan2.operation_id,
            "P2 released on the witness refusal"
        );
        if let Some(member3) = plan3
            .members
            .iter()
            .find(|member| member.window.0 == "win-b")
        {
            assert_eq!(
                member3.before.native, "native-2",
                "replan baselines on the landed fact: {:?}",
                plan3.members
            );
        }
    }
    // Report 6: steady facts, no feedback. Nothing re-triggers.
    let mut steady = landed.clone();
    steady.observation_seq = 6;
    steady.request_seq = 6;
    steady.request_id = "req-6".to_owned();
    accepted(&mut engine, &steady);
    assert!(
        engine
            .desired_shared_roster_plan()
            .is_none_or(|plan| plan.operation_id != plan2.operation_id),
        "steady state does not re-trigger release"
    );
}

#[test]
fn witness_refusal_replans_when_mover_closed() {
    // F1: P1's setter is still in flight when out-b returns; P1 is
    // released and P2 baselined on the pre-landing facts. The setter
    // then lands (win-b on native-2), so P2's witness can never
    // match and KWin stops at preflight. The adapter's structured
    // witness refusal (refused first step, no readbacks) must make
    // core release P2 and replan from the landed facts, not wedge.
    use crate::world_roster::{RosterFeedback, RosterStepFeedback, RosterStepStatus};
    let mut engine = p5b_engine();
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &boot);
    // Report 2: out-b disconnects; P1 pending, setter in flight.
    let mut disc = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [2, 0])];
    accepted(&mut engine, &disc);
    assert!(engine.desired_shared_roster_plan().is_some(), "P1 pending");
    // Report 3: unchanged facts, no feedback (setter still flying).
    let mut flying = disc.clone();
    flying.observation_seq = 3;
    flying.request_seq = 3;
    flying.request_id = "req-3".to_owned();
    accepted(&mut engine, &flying);
    // Report 4: out-b returns, win-b still captured at native-1.
    // P1 releases on the topology change; P2 baselines on these facts.
    let mut back = report_full(
        4,
        4,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    back.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &back);
    let plan2 = engine
        .desired_shared_roster_plan()
        .expect("P2 replanned at the return")
        .clone();
    let step2 = plan2
        .members
        .iter()
        .find(|member| member.window.0 == "win-b")
        .map(|member| member.step_id.clone())
        .or_else(|| plan2.members.first().map(|member| member.step_id.clone()))
        .expect("P2 has a win-b member step");
    // Report 5: the mover win-b has closed; KWin reports the
    // structured witness refusal for P2 instead of feedback. The
    // closed mover is known-gone, not unreadable, so the release
    // must still fire and replan without it.
    let mut landed = report_full(
        5,
        5,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![host_fact("win-a", "out-a", "native-1", 8)],
        vec![],
        "win-a",
        None,
        None,
    );
    landed.closed = vec![WindowId("win-b".to_owned())];
    landed.native = vec![p5b_obs("out-a", [1, 0]), p5b_obs("out-b", [1, 1])];
    let refusal = RosterFeedback {
        operation_id: plan2.operation_id.clone(),
        generation: plan2.generation.clone(),
        revision: plan2.revision,
        steps: std::collections::BTreeMap::from([(
            step2,
            RosterStepFeedback {
                status: RosterStepStatus::Refused,
                before: None,
                after: None,
            },
        )]),
    };
    p5b_feedback(&mut engine, &landed, &refusal);
    assert!(
        engine
            .world
            .settlement
            .shared_roster
            .pending_plan()
            .is_none_or(|plan| plan.operation_id != plan2.operation_id),
        "closed mover does not wedge P2: {:?}",
        engine.world.settlement.shared_roster.pending_plan()
    );
    // P2 released on the witness refusal despite the closed mover;
    // any replan plan must not carry the closed mover.
    if let Some(plan3) = engine.desired_shared_roster_plan() {
        assert_ne!(
            plan3.operation_id, plan2.operation_id,
            "P2 released on the witness refusal"
        );
        assert!(
            plan3
                .members
                .iter()
                .all(|member| member.window.0 != "win-b"),
            "closed mover needs no member step in the replan: {:?}",
            plan3.members
        );
    }
    // Report 6: steady facts, no feedback. Nothing re-triggers.
    let mut steady = landed.clone();
    steady.observation_seq = 6;
    steady.request_seq = 6;
    steady.request_id = "req-6".to_owned();
    accepted(&mut engine, &steady);
    assert!(
        engine
            .desired_shared_roster_plan()
            .is_none_or(|plan| plan.operation_id != plan2.operation_id),
        "steady state does not re-trigger release"
    );
}

/// Returns an engine whose pending plan is P2 from the witness test:
/// P1 released at out-b's return, P2 baselined on win-a/win-b at
/// native-1 on out-a. Also returns P2's operation id and its win-b
/// member step id.
fn p5b_returned_plan2() -> (WorldEngine, String, String) {
    let mut engine = p5b_engine();
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &boot);
    let mut disc = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [2, 0])];
    accepted(&mut engine, &disc);
    let mut flying = disc.clone();
    flying.observation_seq = 3;
    flying.request_seq = 3;
    flying.request_id = "req-3".to_owned();
    accepted(&mut engine, &flying);
    let mut back = report_full(
        4,
        4,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    back.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &back);
    let plan2 = engine
        .desired_shared_roster_plan()
        .expect("P2 replanned at the return")
        .clone();
    let step2 = plan2
        .members
        .iter()
        .find(|member| member.window.0 == "win-b")
        .map(|member| member.step_id.clone())
        .or_else(|| plan2.members.first().map(|member| member.step_id.clone()))
        .expect("P2 has a win-b member step");
    (engine, plan2.operation_id, step2)
}

#[test]
fn witness_refusal_holds_when_baseline_occupant_unreadable() {
    // B3: an ordinary no-readback refusal on matching baseline
    // evidence must stay terminal refused work. When one baseline
    // occupant's fact is unreadable (omitted/empty native, no
    // output, unknown sticky), the baseline match cannot be
    // evaluated, and unreadable evidence authorizes no witness
    // release: P2 stays pending in every variant. (Known-closed
    // occupants stay excluded and still release; see the closed
    // occupant/mover tests above.)
    use crate::world_roster::{RosterFeedback, RosterStepFeedback, RosterStepStatus};
    for variant in ["omitted", "empty", "no-output", "no-sticky"] {
        let (mut engine, plan2_id, step2) = p5b_returned_plan2();
        let mut fact_a = host_fact("win-a", "out-a", "native-1", 8);
        match variant {
            "omitted" => fact_a.native_workspace = NativeWorkspaceFact::Omitted,
            "empty" => fact_a.native_workspace = NativeWorkspaceFact::Value(String::new()),
            "no-output" => fact_a.output = None,
            "no-sticky" => fact_a.sticky = None,
            _ => unreachable!(),
        }
        let mut landed = report_full(
            5,
            5,
            vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
            vec![fact_a, host_fact("win-b", "out-a", "native-1", 60)],
            vec![],
            "win-a",
            None,
            None,
        );
        landed.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
        let refusal = RosterFeedback {
            operation_id: plan2_id.clone(),
            generation: engine
                .desired_shared_roster_plan()
                .expect("P2 pending")
                .generation
                .clone(),
            revision: engine
                .desired_shared_roster_plan()
                .expect("P2 pending")
                .revision,
            steps: std::collections::BTreeMap::from([(
                step2,
                RosterStepFeedback {
                    status: RosterStepStatus::Refused,
                    before: None,
                    after: None,
                },
            )]),
        };
        p5b_feedback(&mut engine, &landed, &refusal);
        assert_eq!(
            engine
                .world
                .settlement
                .shared_roster
                .pending_plan()
                .map(|plan| plan.operation_id.clone()),
            Some(plan2_id.clone()),
            "{variant}: unreadable baseline occupant authorizes no witness release"
        );
    }
}

#[test]
fn partly_proved_plan_releases_on_display_change() {
    // Review note 4: a partly proved plan (append + member applied,
    // views unproved) strands on a display change with no refusal:
    // proved_order can never hold for the old screen set. The same
    // baseline-stale release that covers unproved plans must release
    // it and replan from live facts.
    use crate::world_roster::{
        RosterFeedback, RosterReadback, RosterSlot, RosterStepFeedback, RosterStepStatus,
    };
    let mut engine = p5b_engine();
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [2, 0]), p5b_obs("out-b", [2, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_b = ring_ids(&boot_reply, "out-b");
    let mut disc = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [2, 0])];
    accepted(&mut engine, &disc);
    let plan1 = engine
        .desired_shared_roster_plan()
        .expect("P1 pending")
        .clone();
    // Report 3: append applied, member/views omitted (partly proved).
    let mut applied = report_full(
        3,
        3,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    let mut obs3 = obs("out-a", &["native-1", "native-2", "native-3"], "native-1");
    obs3.occupancy[0].count = Some(1);
    obs3.occupancy[1].count = Some(1);
    obs3.occupancy[2].count = Some(0);
    applied.native = vec![obs3];
    let mut steps = std::collections::BTreeMap::new();
    let mut order = plan1.baseline.native_order.clone();
    for slot in &plan1.slots {
        if let RosterSlot::Append(step) = slot {
            let before = order.clone();
            order.push("native-3".to_owned());
            steps.insert(
                step.clone(),
                RosterStepFeedback {
                    status: RosterStepStatus::Appended,
                    before: Some(RosterReadback::Order(before)),
                    after: Some(RosterReadback::Order(order.clone())),
                },
            );
        }
    }
    let feedback = RosterFeedback {
        operation_id: plan1.operation_id.clone(),
        generation: plan1.generation.clone(),
        revision: plan1.revision,
        steps,
    };
    p5b_feedback(&mut engine, &applied, &feedback);
    assert_eq!(
        engine
            .desired_shared_roster_plan()
            .map(|plan| plan.operation_id.clone()),
        Some(plan1.operation_id.clone()),
        "partly proved plan still pends before any display change"
    );
    // Report 4: out-b returns; no refusal at all.
    let mut back = report_full(
        4,
        4,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    // native-3 (appended under P1) is still in the returning order:
    // the replan from live facts must retire the now-surplus empty
    // desktop with a removal step, not strand it in the ring.
    let mut back_obs = obs("out-a", &["native-1", "native-2", "native-3"], "native-1");
    back_obs.occupancy[0].count = Some(1);
    back_obs.occupancy[1].count = Some(0);
    back_obs.occupancy[2].count = Some(0);
    let mut back_obs_b = obs("out-b", &["native-1", "native-2", "native-3"], "native-1");
    back_obs_b.occupancy[0].count = Some(1);
    back_obs_b.occupancy[1].count = Some(0);
    back_obs_b.occupancy[2].count = Some(0);
    back.native = vec![back_obs, back_obs_b];
    accepted(&mut engine, &back);
    assert!(
        engine
            .desired_shared_roster_plan()
            .is_none_or(|plan| plan.operation_id != plan1.operation_id),
        "partly proved plan released on the display change: {:?}",
        engine.desired_shared_roster_plan()
    );
    // The removal may only materialize once the next steady report
    // replans from the post-release settled state.
    let mut steady = back.clone();
    steady.observation_seq = 5;
    steady.request_seq = 5;
    steady.request_id = "req-5".to_owned();
    accepted(&mut engine, &steady);
    let replanned = engine
        .desired_shared_roster_plan()
        .expect("replan from live facts after the partly proved release");
    assert!(
        replanned
            .removals
            .iter()
            .any(|removal| removal.native == "native-3"),
        "surplus native-3 gets a removal in the replan: {:?}",
        replanned.removals
    );
    assert_eq!(
        member_home(&engine, "win-b"),
        Some(("out-b".to_owned(), ring_b[0].clone())),
        "win-b is home on the returned display"
    );
}

#[test]
fn returning_seeding_skips_unknown_sticky_fact() {
    // Note 3: seeding must skip facts whose sticky state is not
    // proved non-sticky (unknown counts as skippable, matching
    // plan_shared_roster's fence), so the owned workspace claims
    // the native of its proved-non-sticky member instead.
    let mut engine = p5b_engine();
    let mut boot = report_full(
        1,
        1,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-c", "out-b", "native-1", 1980),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![p5b_obs("out-a", [3, 0]), p5b_obs("out-b", [3, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring_b = ring_ids(&boot_reply, "out-b");
    let mut disc = report_full(
        2,
        2,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
            host_fact("win-c", "out-a", "native-1", 112),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    disc.native = vec![p5b_obs("out-a", [3, 0])];
    accepted(&mut engine, &disc);
    assert!(engine.desired_shared_roster_plan().is_some());
    // Return: win-c (sticky unknown) reports on native-1 first,
    // win-b (proved non-sticky) on native-2; both in the one owned
    // workspace b0.
    let mut win_c = host_fact("win-c", "out-b", "native-1", 1928);
    win_c.sticky = None;
    let mut back = report_full(
        3,
        3,
        vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            win_c,
            host_fact("win-b", "out-b", "native-2", 1980),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    back.native = vec![p5b_obs("out-a", [2, 1]), p5b_obs("out-b", [2, 1])];
    let back_reply = accepted(&mut engine, &back);
    let bound = back_reply
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b" && row.id == ring_b[0])
        .and_then(|row| row.native_binding.clone());
    assert_eq!(
        bound.as_deref(),
        Some("native-2"),
        "unknown-sticky fact does not seed the returning slot: {:?}",
        back_reply.workspaces
    );
}
#[test]
fn shared_plan_freeze_withholds_focus_minted_after_stay_send() {
    use crate::ids::{CorrelationId, OwnerId};
    use crate::world_report::BatchedCommand;
    // Reachability for the `freeze_shared_roster_focus` resolvability
    // guard after the User 2026-12-25 stay-send cancellation: a focus
    // command issued AFTER the send in the same batch is a newer
    // decision the cancellation must not touch, but it still mints
    // against the staged (pre-move) scope ws-2, which the send's plan
    // prunes. The guard withholds that grant from the plan and the
    // reply while keeping the retained slot; without it the plan
    // would freeze an unresolvable grant.
    fn obs3(counts: [u32; 3]) -> NativeObservation {
        let mut row = obs("out-a", &["native-1", "native-2", "native-3"], "native-1");
        for (slot, count) in row.occupancy.iter_mut().zip(counts) {
            slot.count = Some(count);
        }
        row
    }
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: true,
            native_dynamic_roster: false,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            above: true,
            tiled_float_transfer: true,
            ..HostCapabilities::default()
        },
    )
    .expect("generation");
    let mut boot = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![obs3([1, 1, 0])];
    let boot_reply = accepted(&mut engine, &boot);
    let ring = ring_ids(&boot_reply, "out-a");
    let mut batched = boot.clone();
    batched.observation_seq = 2;
    batched.request_seq = 2;
    batched.request_id = "req-2".to_owned();
    batched.focused_global = "win-b".to_owned();
    let issue = crate::world_engine::EventIssue {
        owner: OwnerId::parse("adapter-1").expect("owner"),
        correlation: CorrelationId::parse("req-2").expect("correlation"),
    };
    let queued = vec![
        BatchedCommand::new(
            2,
            WorldCommand::Send {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(ring[0].clone()),
                follow: false,
            },
        ),
        BatchedCommand::new(
            3,
            WorldCommand::Focus {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
            },
        ),
    ];
    let (outcome, settlements) = engine.handle_report_v4_batched(&batched, &issue, &queued);
    let reply = match outcome {
        crate::world_run_v4::V4RunOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted batch, got {other:?}"),
    };
    assert_eq!(refusal(&settlements, 2), None, "send executes");
    assert_eq!(refusal(&settlements, 3), None, "focus executes");
    let plan = engine
        .desired_shared_roster_plan()
        .expect("send creates a same-report shared-roster plan");
    assert_eq!(
        plan.projections.get(&OutputId("out-a".to_owned())).cloned(),
        Some(vec![ring[0].clone(), ring[2].clone()]),
        "plan prunes ws-2: {:?}",
        plan.projections
    );
    assert_eq!(
        plan.focus, None,
        "grant naming the pruned ws-2 is not frozen into the plan"
    );
    assert_eq!(
        reply.focus_request, None,
        "grant naming the pruned ws-2 is withheld, not published unresolvable"
    );
    let pending = engine
        .tx(|tx| tx.world.focus.pending_focus.clone())
        .expect("post-send focus decision stays retained, not cancelled");
    assert_eq!(pending.window_id().expect("window target").0, "win-b");
    assert_eq!(
        pending.workspace, ring[1],
        "minted against staged ws-2 scope"
    );
    assert_eq!(pending.cmd_seq, Some(3));
}

fn f1_exact_feedback(
    plan: &crate::world_roster::SharedRosterPlan,
) -> crate::world_roster::RosterFeedback {
    use crate::world_roster::{
        NativeHome, RosterFeedback, RosterReadback, RosterSlot, RosterStepFeedback,
        RosterStepStatus,
    };
    let mut order = plan.baseline.native_order.clone();
    let mut appended = std::collections::BTreeMap::new();
    let mut steps = std::collections::BTreeMap::new();
    for slot in &plan.slots {
        if let RosterSlot::Append(step) = slot {
            let before = order.clone();
            let id = format!("native-{}", order.len() + 1);
            order.push(id.clone());
            appended.insert(step.clone(), id.clone());
            steps.insert(
                step.clone(),
                RosterStepFeedback {
                    status: RosterStepStatus::Appended,
                    before: Some(RosterReadback::Order(before)),
                    after: Some(RosterReadback::Order(order.clone())),
                },
            );
        }
    }
    let resolve = |slot: &RosterSlot| match slot {
        RosterSlot::Existing(native) => native.clone(),
        RosterSlot::Append(step) => appended[step].clone(),
    };
    for member in &plan.members {
        steps.insert(
            member.step_id.clone(),
            RosterStepFeedback {
                status: RosterStepStatus::Applied,
                before: Some(RosterReadback::Home(member.before.clone())),
                after: Some(RosterReadback::Home(NativeHome {
                    output: member.output.clone(),
                    native: resolve(&member.target),
                })),
            },
        );
    }
    for view in &plan.views {
        steps.insert(
            view.step_id.clone(),
            RosterStepFeedback {
                status: RosterStepStatus::Applied,
                before: Some(RosterReadback::Current(view.before.clone())),
                after: Some(RosterReadback::Current(resolve(&view.target))),
            },
        );
    }
    for removal in &plan.removals {
        let before = order.clone();
        order.retain(|id| id != &removal.native);
        steps.insert(
            removal.step_id.clone(),
            RosterStepFeedback {
                status: RosterStepStatus::Applied,
                before: Some(RosterReadback::Order(before)),
                after: Some(RosterReadback::Order(order.clone())),
            },
        );
    }
    RosterFeedback {
        operation_id: plan.operation_id.clone(),
        generation: plan.generation.clone(),
        revision: plan.revision,
        steps,
    }
}

fn f1_retained_ids(engine: &WorldEngine) -> Vec<String> {
    engine
        .world
        .settlement
        .retained
        .iter()
        .map(|r| r.target.operation_id.clone())
        .collect()
}

fn f1_obs4(out: &str, counts: [u32; 4], current: &str) -> NativeObservation {
    let mut row = obs(
        out,
        &["native-1", "native-2", "native-3", "native-4"],
        current,
    );
    for (slot, count) in row.occupancy.iter_mut().zip(counts) {
        slot.count = Some(count);
    }
    row
}

fn f1_obs3(out: &str, counts: [u32; 3], current: &str) -> NativeObservation {
    let mut row = obs(out, &["native-1", "native-2", "native-3"], current);
    for (slot, count) in row.occupancy.iter_mut().zip(counts) {
        slot.count = Some(count);
    }
    row
}

fn f1_mru_shared_engine() -> WorldEngine {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            shared_native_roster: true,
            native_dynamic_roster: false,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            above: true,
            tiled_float_transfer: true,
            ..HostCapabilities::default()
        },
        vec![(
            "migration.refill".to_owned(),
            RawSettingValue::String("most-recently-used-workspace".to_owned()),
        )],
    )
    .expect("generation");
    let _ = engine.apply_test_settings(
        7,
        vec![(
            "refill".to_owned(),
            RawSettingValue::String("most-recently-used-workspace".to_owned()),
        )],
    );
    engine
}

#[test]
fn shared_migration_refill_child_reclaimed_off_source_lets_parent_finish() {
    // Finding 1, shared roster slots: a migration whose paired refill
    // workspace is reclaimed by its returned origin display leaves the
    // child View naming an unringed workspace on the source. Planning
    // bails on that view forever, so the parent migration (and its
    // pending focus) never finish. The child must drop without touching
    // the parent binding; the parent then finishes through a proved plan.
    let mut engine = f1_mru_shared_engine();
    let boot_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-c", "out-c", "native-1", 3848),
            host_fact("win-c2", "out-c", "native-2", 3900),
        ]
    };
    let mut boot = report_full(
        1,
        1,
        vec![
            p5b_scr("out-a", 0, "SN-A"),
            p5b_scr("out-b", 800, "SN-B"),
            p5b_scr("out-c", 1600, "SN-C"),
        ],
        boot_facts(),
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![
        p5b_obs("out-a", [3, 1]),
        p5b_obs("out-b", [3, 1]),
        p5b_obs("out-c", [3, 1]),
    ];
    let reply = accepted(&mut engine, &boot);
    let ring_b = ring_ids(&reply, "out-b");
    let disc_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-c", "out-b", "native-1", 900),
            host_fact("win-c2", "out-b", "native-1", 950),
        ]
    };
    let screens2 = || vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 800, "SN-B")];
    let mut disc = report_full(2, 2, screens2(), disc_facts(), vec![], "win-a", None, None);
    disc.native = vec![p5b_obs("out-a", [4, 0]), p5b_obs("out-b", [4, 0])];
    accepted(&mut engine, &disc);
    let plan = engine
        .desired_shared_roster_plan()
        .cloned()
        .expect("setup: displaced plan forms at disconnect");
    let applied_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-c", "out-b", "native-2", 900),
            host_fact("win-c2", "out-b", "native-3", 950),
        ]
    };
    let mut applied = report_full(
        3,
        3,
        screens2(),
        applied_facts(),
        vec![],
        "win-a",
        None,
        None,
    );
    applied.native = vec![
        f1_obs4("out-a", [2, 1, 1, 0], "native-1"),
        f1_obs4("out-b", [2, 1, 1, 0], "native-1"),
    ];
    p5b_feedback(&mut engine, &applied, &f1_exact_feedback(&plan));
    assert!(
        f1_retained_ids(&engine).is_empty(),
        "setup: disconnect plan proved: {:?}",
        f1_retained_ids(&engine)
    );
    // Seed MRU refill history on out-b: view ws-6, then back to ws-3, so
    // the migration refill names the occupied, reclaimable ws-6.
    let ws6 = engine.world.workspace.mapping["out-b"][2].clone();
    let ws3 = ring_b[0].clone();
    let mut seq = 3u64;
    let mut cmd_current = "native-1";
    for (target_ws, current) in [(ws6.clone(), "native-3"), (ws3.clone(), "native-1")] {
        seq += 1;
        let cmd_seq = if current == "native-3" { 11 } else { 12 };
        let mut cmd = report_full(
            seq,
            seq,
            screens2(),
            applied_facts(),
            vec![],
            "win-b",
            Some(cmd_seq),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(target_ws),
            }),
        );
        cmd.native = vec![
            f1_obs4("out-a", [2, 1, 1, 0], "native-1"),
            f1_obs4("out-b", [2, 1, 1, 0], cmd_current),
        ];
        let (_r, settlements) = accepted_with_settlements(&mut engine, &cmd);
        assert_eq!(
            refusal(&settlements, cmd_seq),
            None,
            "setup view: {settlements:?}"
        );
        let plan = engine
            .desired_shared_roster_plan()
            .cloned()
            .expect("setup: view plan forms");
        seq += 1;
        let mut landed = report_full(
            seq,
            seq,
            screens2(),
            applied_facts(),
            vec![],
            "win-b",
            None,
            None,
        );
        landed.native = vec![
            f1_obs4("out-a", [2, 1, 1, 0], "native-1"),
            f1_obs4("out-b", [2, 1, 1, 0], current),
        ];
        p5b_feedback(&mut engine, &landed, &f1_exact_feedback(&plan));
        cmd_current = current;
    }
    // Migrate ws-3 out-b -> out-a (seq 13).
    let mut mig = report_full(
        8,
        8,
        screens2(),
        applied_facts(),
        vec![],
        "win-b",
        Some(13),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-b".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(ws3.clone()),
        }),
    );
    mig.native = vec![
        f1_obs4("out-a", [2, 1, 1, 0], "native-1"),
        f1_obs4("out-b", [2, 1, 1, 0], "native-1"),
    ];
    let (_r, settlements) = accepted_with_settlements(&mut engine, &mig);
    assert_eq!(
        refusal(&settlements, 13),
        None,
        "setup migrate: {settlements:?}"
    );
    let child = engine
        .world
        .settlement
        .retained
        .iter()
        .find(|r| r.migration_parent_op.as_deref() == Some("op-13"))
        .map(|r| {
            (
                r.target.operation_id.clone(),
                r.target.target_workspace.clone(),
            )
        })
        .expect("setup: paired refill child retained");
    assert_eq!(child.1, ws6, "setup: MRU refill names ws-6: {child:?}");
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-13"
                && matches!(r.target.kind, TransferKind::Migration)
                && r.migration_refill.as_deref() == Some(ws6.as_str())),
        "setup: parent retained with refill: {:?}",
        f1_retained_ids(&engine)
    );
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|p| p.window_id())
            .map(|window| window.0.clone()),
        Some("win-b".to_owned()),
        "setup: pending focus on mover"
    );
    // Settle report: parent and child stay live awaiting the plan.
    let mut settle = report_full(
        9,
        9,
        screens2(),
        applied_facts(),
        vec![],
        "win-b",
        None,
        None,
    );
    settle.native = vec![
        f1_obs4("out-a", [2, 1, 1, 0], "native-1"),
        f1_obs4("out-b", [2, 1, 1, 0], "native-1"),
    ];
    accepted(&mut engine, &settle);
    // out-c returns: ws-5/ws-6 are reclaimed to out-c, leaving the
    // child's ws-6 unringed on out-b.
    let screens3 = || {
        vec![
            p5b_scr("out-a", 0, "SN-A"),
            p5b_scr("out-b", 800, "SN-B"),
            p5b_scr("out-c", 1600, "SN-C"),
        ]
    };
    let mut back = report_full(
        10,
        10,
        screens3(),
        applied_facts(),
        vec![],
        "win-b",
        None,
        None,
    );
    back.native = vec![
        f1_obs4("out-a", [2, 1, 1, 0], "native-1"),
        f1_obs4("out-b", [2, 1, 1, 0], "native-1"),
        f1_obs4("out-c", [2, 1, 1, 0], "native-1"),
    ];
    accepted(&mut engine, &back);
    assert!(
        !engine.world.workspace.mapping["out-b"].contains(&ws6),
        "setup: ws-6 reclaimed off out-b: {:?}",
        engine.world.workspace.mapping
    );
    assert!(
        !f1_retained_ids(&engine).contains(&child.0),
        "paired refill child naming reclaimed ws-6 must drop, retained: {:?}",
        f1_retained_ids(&engine)
    );
    assert!(
        f1_retained_ids(&engine).contains(&"op-13".to_owned()),
        "parent migration stays live: {:?}",
        f1_retained_ids(&engine)
    );
    assert_eq!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .find(|r| r.target.operation_id == "op-13")
            .expect("parent migration retained")
            .migration_refill
            .as_deref(),
        None,
        "parent refill clears when its reclaimed child drops, retained: {:?}",
        f1_retained_ids(&engine)
    );
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|p| p.window_id())
            .map(|window| window.0.clone()),
        Some("win-b".to_owned()),
        "pending focus survives the child drop"
    );
    // A fresh plan now forms and proves; the parent retires with it.
    let plan = engine
        .desired_shared_roster_plan()
        .cloned()
        .expect("plan forms after the child drops");
    let landed_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
            host_fact("win-c", "out-c", "native-1", 900),
            host_fact("win-c2", "out-c", "native-2", 950),
        ]
    };
    let mut landed = report_full(
        11,
        11,
        screens3(),
        landed_facts(),
        vec![],
        "win-b",
        None,
        None,
    );
    landed.native = vec![
        f1_obs3("out-a", [2, 2, 0], "native-2"),
        f1_obs3("out-b", [2, 2, 0], "native-1"),
        f1_obs3("out-c", [2, 2, 0], "native-1"),
    ];
    p5b_feedback(&mut engine, &landed, &f1_exact_feedback(&plan));
    assert!(
        !f1_retained_ids(&engine)
            .iter()
            .any(|op| op == "op-13" || op == &child.0),
        "parent and child retire after the proved plan: {:?}",
        f1_retained_ids(&engine)
    );
    // Later planning still proceeds: a new select executes and plans.
    let mut later = report_full(
        12,
        12,
        screens3(),
        landed_facts(),
        vec![],
        "win-b",
        Some(20),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(
                engine.world.workspace.mapping["out-a"][0].clone(),
            ),
        }),
    );
    later.native = vec![
        f1_obs3("out-a", [2, 2, 0], "native-2"),
        f1_obs3("out-b", [2, 2, 0], "native-1"),
        f1_obs3("out-c", [2, 2, 0], "native-1"),
    ];
    let (_r, settlements) = accepted_with_settlements(&mut engine, &later);
    assert_eq!(
        refusal(&settlements, 20),
        None,
        "later select executes: {settlements:?}"
    );
    assert!(
        engine.desired_shared_roster_plan().is_some(),
        "later planning proceeds after the parent retired"
    );
}

#[test]
fn shared_migration_pair_after_source_disconnect_while_plan_blocked() {
    // Finding 1, shared roster slots: a migration whose paired refill
    // workspace is reclaimed by its returned origin display leaves the
    // child View naming an unringed workspace on the source. Planning
    // bails on that view forever, so the parent migration (and its
    // pending focus) never finish. The child must drop without touching
    // the parent binding; the parent then finishes through a proved plan.
    let mut engine = f1_mru_shared_engine();
    let boot_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-c", "out-c", "native-1", 3848),
            host_fact("win-c2", "out-c", "native-2", 3900),
        ]
    };
    let mut boot = report_full(
        1,
        1,
        vec![
            p5b_scr("out-a", 0, "SN-A"),
            p5b_scr("out-b", 800, "SN-B"),
            p5b_scr("out-c", 1600, "SN-C"),
        ],
        boot_facts(),
        vec![],
        "win-a",
        None,
        None,
    );
    boot.native = vec![
        p5b_obs("out-a", [3, 1]),
        p5b_obs("out-b", [3, 1]),
        p5b_obs("out-c", [3, 1]),
    ];
    let reply = accepted(&mut engine, &boot);
    let ring_b = ring_ids(&reply, "out-b");
    let disc_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-c", "out-b", "native-1", 900),
            host_fact("win-c2", "out-b", "native-1", 950),
        ]
    };
    let screens2 = || vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 800, "SN-B")];
    let mut disc = report_full(2, 2, screens2(), disc_facts(), vec![], "win-a", None, None);
    disc.native = vec![p5b_obs("out-a", [4, 0]), p5b_obs("out-b", [4, 0])];
    accepted(&mut engine, &disc);
    let plan = engine
        .desired_shared_roster_plan()
        .cloned()
        .expect("setup: displaced plan forms at disconnect");
    let applied_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
            host_fact("win-c", "out-b", "native-2", 900),
            host_fact("win-c2", "out-b", "native-3", 950),
        ]
    };
    let mut applied = report_full(
        3,
        3,
        screens2(),
        applied_facts(),
        vec![],
        "win-a",
        None,
        None,
    );
    applied.native = vec![
        f1_obs4("out-a", [2, 1, 1, 0], "native-1"),
        f1_obs4("out-b", [2, 1, 1, 0], "native-1"),
    ];
    p5b_feedback(&mut engine, &applied, &f1_exact_feedback(&plan));
    assert!(
        f1_retained_ids(&engine).is_empty(),
        "setup: disconnect plan proved: {:?}",
        f1_retained_ids(&engine)
    );
    // Seed MRU refill history on out-b: view ws-6, then back to ws-3, so
    // the migration refill names the occupied, reclaimable ws-6.
    let ws6 = engine.world.workspace.mapping["out-b"][2].clone();
    let ws3 = ring_b[0].clone();
    let mut seq = 3u64;
    let mut cmd_current = "native-1";
    for (target_ws, current) in [(ws6.clone(), "native-3"), (ws3.clone(), "native-1")] {
        seq += 1;
        let cmd_seq = if current == "native-3" { 11 } else { 12 };
        let mut cmd = report_full(
            seq,
            seq,
            screens2(),
            applied_facts(),
            vec![],
            "win-b",
            Some(cmd_seq),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(target_ws),
            }),
        );
        cmd.native = vec![
            f1_obs4("out-a", [2, 1, 1, 0], "native-1"),
            f1_obs4("out-b", [2, 1, 1, 0], cmd_current),
        ];
        let (_r, settlements) = accepted_with_settlements(&mut engine, &cmd);
        assert_eq!(
            refusal(&settlements, cmd_seq),
            None,
            "setup view: {settlements:?}"
        );
        let plan = engine
            .desired_shared_roster_plan()
            .cloned()
            .expect("setup: view plan forms");
        seq += 1;
        let mut landed = report_full(
            seq,
            seq,
            screens2(),
            applied_facts(),
            vec![],
            "win-b",
            None,
            None,
        );
        landed.native = vec![
            f1_obs4("out-a", [2, 1, 1, 0], "native-1"),
            f1_obs4("out-b", [2, 1, 1, 0], current),
        ];
        p5b_feedback(&mut engine, &landed, &f1_exact_feedback(&plan));
        cmd_current = current;
    }
    // Migrate ws-3 out-b -> out-a (seq 13).
    let mut mig = report_full(
        8,
        8,
        screens2(),
        applied_facts(),
        vec![],
        "win-b",
        Some(13),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-b".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(ws3.clone()),
        }),
    );
    mig.native = vec![
        f1_obs4("out-a", [2, 1, 1, 0], "native-1"),
        f1_obs4("out-b", [2, 1, 1, 0], "native-1"),
    ];
    mig.gesture_barrier = true;
    let (_r, settlements) = accepted_with_settlements(&mut engine, &mig);
    assert_eq!(
        refusal(&settlements, 13),
        None,
        "setup migrate: {settlements:?}"
    );
    let child_id = engine
        .world
        .settlement
        .retained
        .iter()
        .find(|r| r.migration_parent_op.as_deref() == Some("op-13"))
        .map(|r| r.target.operation_id.clone())
        .expect("setup: paired refill child retained under barrier");
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|p| p.window_id())
            .map(|window| window.0.clone()),
        Some("win-b".to_owned()),
        "setup: pending focus on mover"
    );
    assert!(
        engine.desired_shared_roster_plan().is_none(),
        "setup: gesture barrier blocks the shared plan at migrate: retained {:?} mapping={:?}",
        f1_retained_ids(&engine),
        engine.world.workspace.mapping.keys().collect::<Vec<_>>()
    );
    // Next complete report: source out-b disconnects (out-c already absent).
    let mut gone = report_full(
        9,
        9,
        vec![p5b_scr("out-a", 0, "SN-A")],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 800),
            host_fact("win-c", "out-a", "native-1", 900),
            host_fact("win-c2", "out-a", "native-1", 950),
        ],
        vec![],
        "win-b",
        None,
        None,
    );
    gone.native = vec![p5b_obs("out-a", [4, 0])];
    accepted(&mut engine, &gone);
    assert!(
        !f1_retained_ids(&engine).contains(&child_id),
        "paired refill child drops when its source disconnects before any plan: retained: {:?} mapping: {:?}",
        f1_retained_ids(&engine),
        engine.world.workspace.mapping
    );
    assert!(
        f1_retained_ids(&engine).contains(&"op-13".to_owned()),
        "parent migration stays live: {:?}",
        f1_retained_ids(&engine)
    );
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|p| p.window_id())
            .map(|window| window.0.clone()),
        Some("win-b".to_owned()),
        "pending focus survives the child drop"
    );
    assert!(
        !engine.world.workspace.mapping.contains_key("out-b"),
        "setup: disconnected source leaves the mapping: {:?}",
        engine.world.workspace.mapping.keys().collect::<Vec<_>>()
    );
    // Planning proceeds again: a plan forms over the live display.
    let plan = engine
        .desired_shared_roster_plan()
        .cloned()
        .expect("plan forms after the child drops");
    eprintln!(
        "SEQBD projections={:?} slots={:?}",
        plan.projections, plan.slots
    );
    let landed_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-2", 60),
            host_fact("win-c", "out-a", "native-3", 900),
            host_fact("win-c2", "out-a", "native-4", 950),
        ]
    };
    let mut landed = report_full(
        10,
        10,
        vec![p5b_scr("out-a", 0, "SN-A")],
        landed_facts(),
        vec![],
        "win-b",
        None,
        None,
    );
    // The plan appends native-5; the landed readback lists all five.
    let mut landed_row = obs(
        "out-a",
        &["native-1", "native-2", "native-3", "native-4", "native-5"],
        "native-2",
    );
    for (slot, count) in landed_row.occupancy.iter_mut().zip([1, 1, 1, 1, 0]) {
        slot.count = Some(count);
    }
    landed.native = vec![landed_row];
    p5b_feedback(&mut engine, &landed, &f1_exact_feedback(&plan));
    assert!(
        !f1_retained_ids(&engine)
            .iter()
            .any(|op| op == "op-13" || op == &child_id),
        "parent and child retire after the proved plan: {:?}",
        f1_retained_ids(&engine)
    );
    // Later planning still proceeds: a new select executes and plans.
    let mut later = report_full(
        11,
        11,
        vec![p5b_scr("out-a", 0, "SN-A")],
        landed_facts(),
        vec![],
        "win-b",
        Some(20),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(
                engine.world.workspace.mapping["out-a"][0].clone(),
            ),
        }),
    );
    let mut later_row = obs(
        "out-a",
        &["native-1", "native-2", "native-3", "native-4", "native-5"],
        "native-2",
    );
    for (slot, count) in later_row.occupancy.iter_mut().zip([1, 1, 1, 1, 0]) {
        slot.count = Some(count);
    }
    later.native = vec![later_row];
    let (_r, settlements) = accepted_with_settlements(&mut engine, &later);
    assert_eq!(
        refusal(&settlements, 20),
        None,
        "later select executes: {settlements:?}"
    );
    assert!(
        engine.desired_shared_roster_plan().is_some(),
        "later planning proceeds after the parent retired"
    );
}

#[test]
fn static_migration_parent_finishes_after_refill_reclaimed_to_returned_display() {
    // Finding 1, static per-output (host-owned) host: the refill
    // workspace is reclaimed to its returned origin display while the
    // migration is live on the target. Without the drop, the parent
    // holds forever on the refill check even after every member lands
    // and the target echo completes.
    let mut engine = static_engine();
    let scr = |with_c: bool| {
        let mut v = vec![p5b_scr("out-a", 0, "SN-A"), p5b_scr("out-b", 800, "SN-B")];
        if with_c {
            v.push(p5b_scr("out-c", 1600, "SN-C"));
        }
        v
    };
    let boot_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-a2", "out-a", "native-2", 120),
            host_fact("win-b", "out-b", "native-1", 808),
            host_fact("win-c", "out-c", "native-1", 1608),
        ]
    };
    let mut boot = report_full(1, 1, scr(true), boot_facts(), vec![], "win-c", None, None);
    boot.native = vec![
        p5b_obs("out-a", [1, 1]),
        p5b_obs("out-b", [1, 0]),
        p5b_obs("out-c", [1, 0]),
    ];
    let reply = accepted(&mut engine, &boot);
    let ring_b = ring_ids(&reply, "out-b");
    let migrating = ring_b[0].clone();
    let disc_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-a2", "out-a", "native-2", 120),
            host_fact("win-b", "out-b", "native-1", 808),
            host_fact("win-c", "out-b", "native-1", 900),
        ]
    };
    let mut disc = report_full(2, 2, scr(false), disc_facts(), vec![], "win-c", None, None);
    disc.native = vec![p5b_obs("out-a", [1, 1]), p5b_obs("out-b", [2, 0])];
    accepted(&mut engine, &disc);
    // Migrate the ring head out-b -> out-a, seq 10.
    let mut mig = report_full(
        3,
        3,
        scr(false),
        disc_facts(),
        vec![],
        "win-b",
        Some(10),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-b".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(migrating.clone()),
        }),
    );
    mig.native = vec![p5b_obs("out-a", [1, 1]), p5b_obs("out-b", [2, 0])];
    let (_r, settlements) = accepted_with_settlements(&mut engine, &mig);
    assert_eq!(
        refusal(&settlements, 10),
        None,
        "setup migrate: {settlements:?}"
    );
    let child = engine
        .world
        .settlement
        .retained
        .iter()
        .find(|r| r.migration_parent_op.as_deref() == Some("op-10"))
        .map(|r| {
            (
                r.target.operation_id.clone(),
                r.target.target_output.0.clone(),
                r.target.target_workspace.clone(),
            )
        })
        .expect("setup: paired refill child retained");
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-10"
                && matches!(r.target.kind, TransferKind::Migration)
                && r.migration_refill.as_deref() == Some(child.2.as_str())),
        "setup: parent retained with refill: {:?}",
        f1_retained_ids(&engine)
    );
    // out-c returns with the same facts: the refill workspace is
    // reclaimed to out-c and leaves the child's output ring.
    let mut back = report_full(4, 4, scr(true), disc_facts(), vec![], "win-b", None, None);
    back.native = vec![
        p5b_obs("out-a", [1, 1]),
        p5b_obs("out-b", [2, 0]),
        p5b_obs("out-c", [0, 0]),
    ];
    accepted(&mut engine, &back);
    assert!(
        !engine.world.workspace.mapping[child.1.as_str()].contains(&child.2),
        "setup: refill workspace reclaimed off {}: {:?}",
        child.1,
        engine.world.workspace.mapping
    );
    // The parent migration survives the reclaim of its refill child
    // (this host carries no pending_focus for it, verified at setup:
    // the parent transfer itself is the live carrier).
    assert!(
        f1_retained_ids(&engine).contains(&"op-10".to_owned()),
        "parent migration stays live after the child reclaim: {:?}",
        f1_retained_ids(&engine)
    );
    // Landed: win-b arrives on out-a's new third native desktop (the
    // correlated creation binds it to the migrated workspace), out-a
    // shows it, every screen complete.
    let landed_facts = || {
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-a2", "out-a", "native-2", 120),
            host_fact("win-b", "out-a", "native-3", 60),
            host_fact("win-c", "out-b", "native-1", 900),
        ]
    };
    let mut obs_a3 = obs("out-a", &["native-1", "native-2", "native-3"], "native-3");
    obs_a3.occupancy[0].count = Some(1);
    obs_a3.occupancy[1].count = Some(1);
    obs_a3.occupancy[2].count = Some(1);
    let mut landed = report_full(5, 5, scr(true), landed_facts(), vec![], "win-b", None, None);
    landed.native = vec![obs_a3, p5b_obs("out-b", [1, 0]), p5b_obs("out-c", [0, 0])];
    {
        use crate::world_report::{FrameSetter, NativeCreationAttempt};
        let op = engine
            .world
            .settlement
            .retained_creations
            .iter()
            .find(|c| c.logical_workspace == migrating && c.target_output.0 == "out-a")
            .map(|c| c.operation_id.clone())
            .expect("setup: migrated workspace creation pending");
        landed.creation_attempts = vec![NativeCreationAttempt {
            operation_id: op,
            logical_workspace: migrating.clone(),
            target_output: OutputId("out-a".to_owned()),
            setter: FrameSetter::Accepted,
            order_before: vec!["native-1".to_owned(), "native-2".to_owned()],
            order_after: vec![
                "native-1".to_owned(),
                "native-2".to_owned(),
                "native-3".to_owned(),
            ],
            created_native: Some("native-3".to_owned()),
            attempt_ms: 5,
        }];
    }
    accepted(&mut engine, &landed);
    assert!(
        !f1_retained_ids(&engine).contains(&child.0),
        "paired refill child naming the reclaimed workspace must drop, retained: {:?}",
        f1_retained_ids(&engine)
    );
    assert!(
        !f1_retained_ids(&engine).contains(&"op-10".to_owned()),
        "parent migration finishes once members land and the target shows: {:?}",
        f1_retained_ids(&engine)
    );
    // Later commands still execute: migrate the workspace back.
    let mut again = report_full(
        6,
        6,
        scr(true),
        landed_facts(),
        vec![],
        "win-b",
        Some(20),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(migrating.clone()),
        }),
    );
    again.native = vec![
        obs("out-a", &["native-1", "native-2", "native-3"], "native-3"),
        p5b_obs("out-b", [1, 0]),
        p5b_obs("out-c", [0, 0]),
    ];
    for row in again.native[0].occupancy.iter_mut() {
        row.count = Some(1);
    }
    let (_r, settlements) = accepted_with_settlements(&mut engine, &again);
    assert_eq!(
        refusal(&settlements, 20),
        None,
        "later migrate executes: {settlements:?}"
    );
    assert!(
        f1_retained_ids(&engine).contains(&"op-20".to_owned()),
        "later migration retains its parent: {:?}",
        f1_retained_ids(&engine)
    );
}

#[test]
fn separate_host_owned_total_loss_converges_to_receipt_then_return() {
    // Separate-mode total loss under host-owned domains: after a
    // held/incomplete loss, a replacement display receives the
    // displaced rings. Reply and membership report the host
    // receipt truth (the replacement's own native unit) from the
    // first report, with no actuated move and no duplicate home;
    // a physical return reporting its original native desktop
    // reconverges membership onto the original workspace.
    let mut engine = static_engine();
    let scr = |out: &str, x: i32, serial: &str| {
        let mut row = screen(out, x);
        row.identity.manufacturer = Some("Acme".to_owned());
        row.identity.model = Some("Panel".to_owned());
        row.identity.serial = Some(serial.to_owned());
        row.identity.connector = Some(format!("conn-{out}"));
        row
    };
    let obs = |out: &str, native: &str| NativeObservation {
        output: OutputId(out.to_owned()),
        native_order: vec![native.to_owned()],
        current_native: Some(native.to_owned()),
        occupancy: vec![NativeOccupancy {
            native: native.to_owned(),
            count: Some(1),
        }],
        current_known: true,
        detached_current: None,
    };
    let mut boot = report_full(
        1,
        1,
        vec![scr("out-a", 0, "SN-A"), scr("out-b", 1920, "SN-B")],
        vec![
            host_fact("win-a", "out-a", "n-a", 8),
            host_fact("win-b", "out-b", "n-b", 1928),
        ],
        vec![],
        "",
        None,
        None,
    );
    boot.native = vec![obs("out-a", "n-a"), obs("out-b", "n-b")];
    accepted(&mut engine, &boot);
    let home_a = member_home(&engine, "win-a").expect("win-a home at boot");
    let _home_b = member_home(&engine, "win-b").expect("win-b home at boot");

    let mut loss = report_full(2, 2, vec![], vec![], vec![], "", None, None);
    loss.held_screens = ["out-a", "out-b"]
        .into_iter()
        .enumerate()
        .map(|(ordinal, output)| crate::world_report::HeldScreenRow {
            output: OutputId(output.to_owned()),
            ordinal,
            diagnostic: crate::world_report::RowDiagnostic {
                scope: crate::world_report::AuthorityScope::Output(OutputId(output.to_owned())),
                row: crate::world_report::RowDiagnosticLane::Screen,
                id: Some(output.to_owned()),
                kind: RowDiagnosticKind::Unreadable,
            },
        })
        .collect();
    loss.held_windows = [("win-a", "out-a"), ("win-b", "out-b")]
        .into_iter()
        .enumerate()
        .map(|(ordinal, (window, output))| HeldWindowRow {
            window: WindowId(window.to_owned()),
            ordinal,
            output: Some(OutputId(output.to_owned())),
            has_native_workspace: false,
            diagnostic: None,
            kind: RowDiagnosticKind::Unreadable,
        })
        .collect();
    loss.inventory_complete = false;
    accepted(&mut engine, &loss);

    let mut replaced = report_full(
        3,
        3,
        vec![scr("out-c", 3840, "SN-C")],
        vec![
            host_fact("win-a", "out-c", "n-c", 3848),
            host_fact("win-b", "out-c", "n-c", 3860),
        ],
        vec![],
        "",
        None,
        None,
    );
    replaced.native = vec![obs("out-c", "n-c")];
    let replaced_reply = accepted(&mut engine, &replaced);
    // First reply reports host truth: both windows ride the
    // replacement's receipt workspace, exactly once each, and no
    // transfer actuates a move to the (unbacked) displaced units.
    assert!(
        replaced_reply.transfers.is_empty(),
        "no false move issued on the replacement report: {:?}",
        replaced_reply.transfers
    );
    for window in ["win-a", "win-b"] {
        let rows: Vec<_> = replaced_reply
            .windows
            .iter()
            .filter(|row| row.lifetime.0 == window)
            .collect();
        assert_eq!(rows.len(), 1, "{window} has exactly one reply home");
        let receipt_home = member_home(&engine, window).expect("member home");
        assert_eq!(
            rows[0].workspace, receipt_home.1,
            "{window} reply home matches its single membership home"
        );
    }
    let receipt_ws = member_home(&engine, "win-a").expect("win-a home").1;
    for seq in [4u64, 5] {
        let mut again = report_full(
            seq,
            seq,
            vec![scr("out-c", 3840, "SN-C")],
            vec![
                host_fact("win-a", "out-c", "n-c", 3848),
                host_fact("win-b", "out-c", "n-c", 3860),
            ],
            vec![],
            "",
            None,
            None,
        );
        again.native = vec![obs("out-c", "n-c")];
        let reply = accepted(&mut engine, &again);
        // Steady state: receipt membership is stable, reply rows
        // match it exactly once per window, and still no transfer
        // actuates a move toward the unbacked displaced units.
        assert!(
            reply.transfers.is_empty(),
            "seq{seq}: no false move issued: {:?}",
            reply.transfers
        );
        for window in ["win-a", "win-b"] {
            assert_eq!(
                member_home(&engine, window),
                Some(("out-c".to_owned(), receipt_ws.clone())),
                "seq{seq} {window} receipt membership stable"
            );
            let rows: Vec<_> = reply
                .windows
                .iter()
                .filter(|row| row.lifetime.0 == window)
                .collect();
            assert_eq!(rows.len(), 1, "seq{seq} {window} exactly one reply home");
            assert_eq!(
                rows[0].workspace, receipt_ws,
                "seq{seq} {window} reply truth"
            );
        }
    }
    let mut a_back = report_full(
        6,
        6,
        vec![scr("out-a", 0, "SN-A"), scr("out-c", 3840, "SN-C")],
        vec![
            host_fact("win-a", "out-a", "n-a", 8),
            host_fact("win-b", "out-c", "n-c", 3860),
        ],
        vec![],
        "",
        None,
        None,
    );
    a_back.native = vec![obs("out-a", "n-a"), obs("out-c", "n-c")];
    let back_reply = accepted(&mut engine, &a_back);
    // Physical return converges honestly: win-a reports its
    // original native desktop on the reclaiming display and its
    // membership is back on its original workspace, with no
    // transfer actuated at any point and no duplicate homes.
    // win-b, still physically on the replacement, stays on the
    // receipt workspace.
    assert!(
        back_reply.transfers.is_empty(),
        "no false move issued on return: {:?}",
        back_reply.transfers
    );
    assert_eq!(
        member_home(&engine, "win-a"),
        Some(("out-a".to_owned(), home_a.1.clone())),
        "win-a membership restored on physical return"
    );
    assert_eq!(
        member_home(&engine, "win-b"),
        Some(("out-c".to_owned(), receipt_ws.clone())),
        "win-b stays on the replacement receipt workspace"
    );
    for window in ["win-a", "win-b"] {
        let rows: Vec<_> = back_reply
            .windows
            .iter()
            .filter(|row| row.lifetime.0 == window)
            .collect();
        assert_eq!(
            rows.len(),
            1,
            "{window} exactly one reply home after return"
        );
    }
}
