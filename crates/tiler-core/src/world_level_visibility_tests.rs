//! Stage-1 GNOME tiler-owned core rules: capability invariants for
//! `stateNeutralSuppression` / `levelTriggeredVisibility`, level-triggered
//! visibility publication from home, state-neutral selection gates,
//! transient root homing, the general focus-on-owned-suppressed rule, and
//! proved-static-secondary sticky-null admission for non-host-owned hosts.

use std::collections::BTreeSet;

use crate::connection::{ApplicationIdentity, HandshakeRequest, HostCapabilities, ProtocolKind};
use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::session::DomainKey;
use crate::size_hints::WindowSizeHints;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    ArrivalBracket, ArrivalLocation, FocusDisposition, FocusFeedback, FrameSetter, HeldWindowRow,
    LastWritePath, MemberAttempt, NativeWorkspaceFact, PresentationRowV4, RowDiagnosticKind,
    ScopeAuthority, ScreenReport, VisibilityAttempt, VisibilityFact, VisibilityReason,
    VisibilitySample, WORLD_CONTRACT_VERSION, WindowFact, WorkspaceRef, WorldCommand,
    WorldReportV4,
};
use crate::world_v4_support_tests::empty_ingress;

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn screen(output: &str, x: i32) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, 0, 800, 600)),
        work_area: Some(rect(x, 0, 800, 600)),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    }
}

fn sfact(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        window: WindowId(window.to_owned()),
        output: Some(OutputId(output.to_owned())),
        rect: Some(rect(x, 0, 40, 90)),
        fullscreen: Some(false),
        maximized: Some(false),
        sticky: None,
        hints: Some(WindowSizeHints::none()),
        minimized: Some(false),
        native_workspace: NativeWorkspaceFact::Omitted,
        host_hidden: Some(false),
        privileged: Some(false),
        managed: Some(true),
        accepts_input: Some(true),
        activation_inhibited: Some(false),
        tool_window: Some(false),
        owned: Some(false),
        transient: Some(false),
        modal: Some(false),
        resizable: Some(true),
        above: Some(false),
        below: Some(false),
        owner: None,
        parent: None,
        role: None,
        app_id: None,
        executable: Some("synthetic.exe".to_owned()),
        process_id: Some("foreign-pid".to_owned()),
        class: Some("Synthetic".to_owned()),
        title: None,
        window_type: Some(crate::world_report::WindowType::Normal),
        activation_policy: Some(crate::world_report::ActivationPolicy::Regular),
        layer: Some(0),
        shell_surface: Some(false),
        fullscreen_owner: None,
        fullscreen_exitable: None,
        suppression_available: Some(true),
        visibility: VisibilityFact {
            visible: Some(true),
            suppression_owned: Some(false),
        },
        detached_surface: None,
        home_seed: None,
    }
}

fn transient(fact: &mut WindowFact, owner: &str) {
    fact.transient = Some(true);
    fact.modal = Some(true);
    fact.owner = Some(WindowId(owner.to_owned()));
}

fn nonmodal_dialog(fact: &mut WindowFact, owner: &str) {
    fact.transient = Some(true);
    fact.modal = Some(false);
    fact.owner = Some(WindowId(owner.to_owned()));
}

fn caps_plain() -> HostCapabilities {
    HostCapabilities {
        window_suppression: true,
        maximize: true,
        ..Default::default()
    }
}

fn caps_level() -> HostCapabilities {
    HostCapabilities {
        window_suppression: true,
        level_triggered_visibility: true,
        maximize: true,
        ..Default::default()
    }
}

fn caps_neutral() -> HostCapabilities {
    HostCapabilities {
        window_suppression: true,
        state_neutral_suppression: true,
        maximize: true,
        ..Default::default()
    }
}

fn caps_both() -> HostCapabilities {
    HostCapabilities {
        window_suppression: true,
        state_neutral_suppression: true,
        level_triggered_visibility: true,
        maximize: true,
        ..Default::default()
    }
}

fn engine_with_caps(caps: HostCapabilities) -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", caps).expect("generation")
}

#[allow(clippy::too_many_arguments)]
fn report(
    seq: u64,
    windows: Vec<WindowFact>,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    focused: &str,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: seq,
        request_seq: seq,
        request_id: format!("req-{seq}"),
        command_seq,
        command,
        screens: vec![screen("out-a", 0)],
        windows,
        held_windows: Vec::new(),
        closed: Vec::new(),
        native: Vec::new(),
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: focused.to_owned(),
        foreground_known: !focused.is_empty(),
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: None,
        held_screens: Vec::new(),
        inventory_complete: true,
        gesture_barrier: false,
        gesture: None,
        monotonic_ms: 0,
        frames: Vec::new(),
        member_attempts: Vec::new(),
        view_attempts: Vec::new(),
        creation_attempts: Vec::new(),
        held_attempts: Vec::new(),
        state_attempts: Vec::new(),
        visibility_attempts: Vec::new(),
        focus_changes: None,
        focus_feedback: Vec::new(),
        presentation: PresentationRowV4::Valid(empty_ingress()),
        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> crate::world_report::WorldReplyV4 {
    match engine.handle_report(report, &[]) {
        (WorldOutcome::Accepted(reply), _) => reply,
        (other, _) => panic!("expected accepted, got {other:?}"),
    }
}

fn ring_ids(reply: &crate::world_report::WorldReplyV4, output: &str) -> Vec<String> {
    reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output)
        .map(|row| row.id.clone())
        .collect()
}

fn row<'a>(
    reply: &'a crate::world_report::WorldReplyV4,
    window: &str,
) -> &'a crate::world_report::WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("missing window row {window}"))
}

fn send(
    engine: &mut WorldEngine,
    seq: u64,
    window: &str,
    away: &str,
    facts: Vec<WindowFact>,
) -> crate::world_report::WorldReplyV4 {
    accepted(
        engine,
        &report(
            seq,
            facts,
            Some(seq),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(away.to_owned()),
                follow: false,
            }),
            window,
        ),
    )
}

fn two_window_boot(
    caps: HostCapabilities,
) -> (
    WorldEngine,
    String,
    String,
    crate::world_report::WorldReplyV4,
) {
    let mut engine = engine_with_caps(caps);
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
            None,
            None,
            "",
        ),
    );
    let ring = ring_ids(&boot, "out-a");
    assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
    (engine, ring[0].clone(), ring[1].clone(), boot)
}

#[test]
fn capability_flags_refuse_unless_non_host_owned_suppression_capable() {
    let identity = ApplicationIdentity {
        app_id: None,
        executable: Some("example".into()),
        process_id: Some("pid-1".into()),
    };
    let handshake = |caps: HostCapabilities| HandshakeRequest {
        adapter: "adapter-1".into(),
        request: "handshake-1".into(),
        application_identity: identity.clone(),
        capabilities: caps,
    };
    let refused = [
        HostCapabilities {
            host_owned: true,
            window_suppression: true,
            state_neutral_suppression: true,
            ..Default::default()
        },
        HostCapabilities {
            host_owned: false,
            window_suppression: false,
            state_neutral_suppression: true,
            ..Default::default()
        },
        HostCapabilities {
            host_owned: true,
            window_suppression: true,
            level_triggered_visibility: true,
            ..Default::default()
        },
        HostCapabilities {
            host_owned: false,
            window_suppression: false,
            level_triggered_visibility: true,
            ..Default::default()
        },
    ];
    for caps in refused {
        let mut engine = WorldEngine::new("gen-1").unwrap();
        let reply = engine.handshake(&handshake(caps));
        assert_eq!(reply.kind, Some(ProtocolKind::Malformed));
        assert!(reply.generation.is_none(), "no generation on refusal");
        assert_eq!(engine.capabilities(), None, "no state on refusal");
    }
    // The sanctioned combination binds.
    let mut engine = WorldEngine::new("gen-1").unwrap();
    let reply = engine.handshake(&handshake(HostCapabilities {
        host_owned: false,
        window_suppression: true,
        state_neutral_suppression: true,
        level_triggered_visibility: true,
        ..Default::default()
    }));
    assert_eq!(reply.kind, None);
    assert!(reply.generation.is_some());
}

#[test]
fn level_visibility_publishes_hide_after_send_without_follow() {
    let (mut engine, _home, away, _boot) = two_window_boot(caps_level());
    // Send w2 away without following: the very publication resolving the
    // send already carries w2's level hide (home away, view still home),
    // with no selection command anywhere.
    let sent = send(
        &mut engine,
        2,
        "w2",
        &away,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
    );
    let target = row(&sent, "w2")
        .visibility
        .expect("level hide on the send publication");
    assert!(!target.shown, "away home under home view hides");
    assert_eq!(
        row(&sent, "w2").visibility_authority,
        ScopeAuthority::Controlled
    );
    let rev = target.revision;
    // A later plain publication repeats the same revision: level-triggered
    // re-expression is not a new write.
    let later = accepted(
        &mut engine,
        &report(
            3,
            vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
            None,
            None,
            "w1",
        ),
    );
    let repeated = row(&later, "w2").visibility.expect("level hide repeats");
    assert!(!repeated.shown);
    assert_eq!(
        repeated.revision, rev,
        "same lifetime/target keeps revision"
    );
    // The viewed-home member carries a level shown target too.
    let shown = row(&later, "w1")
        .visibility
        .expect("level shown at home view");
    assert!(shown.shown);
}

#[test]
fn level_visibility_hides_new_window_on_hidden_workspace() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
    let away = ring[1].clone();
    // A window first observed in the very report whose transfer homes it
    // on the hidden workspace gets its hide in that same publication.
    let introduced = send(
        &mut engine,
        2,
        "w3",
        &away,
        vec![sfact("w1", "out-a", 0), sfact("w3", "out-a", 200)],
    );
    let w3 = row(&introduced, "w3");
    assert_eq!(w3.workspace, away);
    let target = w3.visibility.expect("new hidden-workspace window hides");
    assert!(!target.shown);
    assert_eq!(w3.visibility_authority, ScopeAuthority::Controlled);
}

#[test]
fn level_members_maximized_fullscreen_minimized_controlled_only_when_state_neutral() {
    for (caps, neutral) in [(caps_both(), true), (caps_level(), false)] {
        let mut engine = engine_with_caps(caps);
        let boot = accepted(
            &mut engine,
            &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
        );
        let ring = ring_ids(&boot, "out-a");
        assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
        let away = ring[1].clone();
        // Home w2/w3/w4 on the hidden workspace first (facts still
        // neutral), then flip their state facts in a plain publication.
        let _ = send(
            &mut engine,
            2,
            "w2",
            &away,
            vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        );
        let _ = send(
            &mut engine,
            3,
            "w3",
            &away,
            vec![
                sfact("w1", "out-a", 0),
                sfact("w2", "out-a", 100),
                sfact("w3", "out-a", 200),
            ],
        );
        let _ = send(
            &mut engine,
            4,
            "w4",
            &away,
            vec![
                sfact("w1", "out-a", 0),
                sfact("w2", "out-a", 100),
                sfact("w3", "out-a", 200),
                sfact("w4", "out-a", 300),
            ],
        );
        let mut maximized = sfact("w2", "out-a", 100);
        maximized.maximized = Some(true);
        let mut fullscreen = sfact("w3", "out-a", 200);
        fullscreen.fullscreen = Some(true);
        let mut minimized = sfact("w4", "out-a", 300);
        minimized.minimized = Some(true);
        minimized.visibility.visible = Some(false);
        let reply = accepted(
            &mut engine,
            &report(
                5,
                vec![sfact("w1", "out-a", 0), maximized, fullscreen, minimized],
                None,
                None,
                "w1",
            ),
        );
        for window in ["w2", "w3", "w4"] {
            let member = row(&reply, window);
            let target = member
                .visibility
                .unwrap_or_else(|| panic!("{window} carries a level target"));
            assert!(!target.shown, "{window} hides from its hidden home");
            if neutral {
                assert_eq!(
                    member.visibility_authority,
                    ScopeAuthority::Controlled,
                    "{window} is controlled under state-neutral suppression"
                );
            } else {
                assert!(
                    matches!(member.visibility_authority, ScopeAuthority::Hold(_)),
                    "{window} stays held without state-neutral suppression, got {:?}",
                    member.visibility_authority
                );
            }
        }
    }
}

#[test]
fn level_visibility_stays_silent_when_current_view_unknown() {
    let (mut engine, _home, _away, boot) = two_window_boot(caps_level());
    let mut desires = boot.windows.clone();
    for desire in &mut desires {
        desire.visibility = None;
    }
    // Forget the output's ring (hence its current view), then decorate:
    // no controlled target may be minted for any home on that output.
    engine.world.workspace.mapping.remove("out-a");
    {
        let mut tx = crate::world_transaction::WorldTransaction::new(
            &engine.connection,
            &[],
            &mut engine.world,
        );
        tx.decorate_level_visibility(&BTreeSet::new(), &mut desires);
    }
    for desire in &desires {
        assert!(
            desire.visibility.is_none(),
            "{} must carry no level target while the view is unknown",
            desire.lifetime.0
        );
    }
}

#[test]
fn transient_follows_root_home_and_moves_with_root() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let mut w2 = sfact("w2", "out-a", 100);
    transient(&mut w2, "w1");
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let introduced = accepted(
        &mut engine,
        &report(
            2,
            vec![sfact("w1", "out-a", 0), w2.clone(), w3.clone()],
            None,
            None,
            "",
        ),
    );
    assert_eq!(
        row(&introduced, "w2").workspace,
        home,
        "transient takes root home"
    );
    assert_eq!(
        row(&introduced, "w3").workspace,
        home,
        "chain takes root home"
    );
    let _sent = send(
        &mut engine,
        3,
        "w1",
        &away,
        vec![sfact("w1", "out-a", 0), w2.clone(), w3.clone()],
    );
    let later = accepted(
        &mut engine,
        &report(4, vec![sfact("w1", "out-a", 0), w2, w3], None, None, ""),
    );
    for window in ["w2", "w3"] {
        let member = row(&later, window);
        assert_eq!(member.workspace, away, "{window} moved with its root");
        let target = member
            .visibility
            .expect("transient hides on hidden root home");
        assert!(!target.shown, "{window} follows root visibility");
    }
}

#[test]
fn transient_owner_cycle_never_homes_from_the_cycle() {
    let mut engine = engine_with_caps(caps_level());
    let mut w1 = sfact("w1", "out-a", 0);
    transient(&mut w1, "w2");
    let mut w2 = sfact("w2", "out-a", 100);
    transient(&mut w2, "w1");
    let boot = accepted(&mut engine, &report(1, vec![w1, w2], None, None, ""));
    let ring = ring_ids(&boot, "out-a");
    let home = &ring[0];
    for window in ["w1", "w2"] {
        let member = row(&boot, window);
        assert_eq!(&member.workspace, home, "{window} keeps its own home");
        assert!(
            member.visibility.is_none(),
            "{window} gets no controlled hide from a cyclic root"
        );
    }
}

#[test]
fn transient_unreadable_root_is_not_homed_from_it_and_stays_shown() {
    let mut engine = engine_with_caps(caps_level());
    let mut w2 = sfact("w2", "out-a", 100);
    transient(&mut w2, "ghost-owner");
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0), w2], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let member = row(&boot, "w2");
    assert_eq!(
        member.workspace, ring[0],
        "own home, never the absent root's"
    );
    assert!(
        member.visibility.is_none(),
        "no controlled hide without a readable root"
    );
    assert!(
        row(&boot, "w1").visibility.is_some(),
        "the readable root family still publishes level visibility"
    );
}

fn as_ownerless_modal(fact: &mut WindowFact) {
    // The shape a correct producer emits for a surviving modal
    // dialog whose native parent closed: transient/modal facts
    // preserved, owner identity null (owner is a known-live
    // relationship, so a dead parent is never named).
    fact.transient = Some(true);
    fact.modal = Some(true);
    fact.owner = None;
}

fn as_ghost_owner_modal(fact: &mut WindowFact) {
    // A positively named owner that is absent from the staged
    // facts (unknown/held/excluded identity): the chain is broken.
    transient(fact, "ghost-owner");
}

#[test]
fn ownerless_modal_hides_independently_but_missing_owner_stays_shown() {
    // Same boot and switch cycle for both shapes; only the owner
    // identity differs. The ownerless modal homes/hides on its own
    // home across the cycle; the named-but-absent owner is a broken
    // chain and never receives a controlled target at any step.
    for (name, mutate, controlled) in [
        ("ownerless", as_ownerless_modal as fn(&mut WindowFact), true),
        (
            "missing-owner",
            as_ghost_owner_modal as fn(&mut WindowFact),
            false,
        ),
    ] {
        let mut engine = engine_with_caps(caps_both());
        let facts = |seq_facts: &mut Vec<WindowFact>| {
            mutate(&mut seq_facts[1]);
        };
        let mut boot_facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)];
        facts(&mut boot_facts);
        let boot = accepted(&mut engine, &report(1, boot_facts, None, None, ""));
        let ring = ring_ids(&boot, "out-a");
        let (home, away) = (ring[0].clone(), ring[1].clone());
        assert_eq!(
            row(&boot, "w2").workspace,
            home,
            "{name}: w2 homed on its own home"
        );
        let select = |engine: &mut WorldEngine, seq: u64, ws: &str| {
            let mut fs = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)];
            mutate(&mut fs[1]);
            accepted(
                engine,
                &report(
                    seq,
                    fs,
                    Some(seq),
                    Some(WorldCommand::SelectWorkspace {
                        output: OutputId("out-a".to_owned()),
                        workspace: WorkspaceId(ws.to_owned()),
                    }),
                    "",
                ),
            )
        };
        // Switch off w2's home: the ownerless modal takes an actual
        // controlled hide; the missing-owner chain publishes no
        // target and stays shown across the switch.
        let away_reply = select(&mut engine, 2, &away);
        let away_row = row(&away_reply, "w2");
        if controlled {
            let hidden = away_row
                .visibility
                .expect("ownerless modal hides when switched off its home");
            assert!(!hidden.shown, "ownerless modal is hidden on the away view");
            assert_eq!(
                away_row.visibility_authority,
                ScopeAuthority::Controlled,
                "ownerless modal hide is controlled"
            );
        } else {
            assert!(
                away_row.visibility.is_none(),
                "missing-owner modal publishes no hide and stays shown away; got {:?}",
                away_row.visibility
            );
        }
        // Switch back home: the ownerless modal shows again under
        // control; the missing-owner chain still publishes nothing.
        let home_reply = select(&mut engine, 3, &home);
        let home_row = row(&home_reply, "w2");
        if controlled {
            let shown = home_row
                .visibility
                .expect("ownerless modal shows again on return home");
            assert!(shown.shown, "ownerless modal is shown on return home");
            assert_eq!(
                home_row.visibility_authority,
                ScopeAuthority::Controlled,
                "ownerless modal show on return is controlled"
            );
        } else {
            assert!(
                home_row.visibility.is_none(),
                "missing-owner modal still publishes no target on return; got {:?}",
                home_row.visibility
            );
        }
    }
}

fn selection_reply(
    caps: HostCapabilities,
    mutate: fn(&mut WindowFact),
) -> (crate::world_report::WorldReplyV4, String) {
    let (mut engine, _home, away, _boot) = two_window_boot(caps);
    let _sent = send(
        &mut engine,
        2,
        "w2",
        &away,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
    );
    let mut w2 = sfact("w2", "out-a", 100);
    mutate(&mut w2);
    let reply = accepted(
        &mut engine,
        &report(
            3,
            vec![sfact("w1", "out-a", 0), w2],
            Some(3),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(away.clone()),
            }),
            "",
        ),
    );
    (reply, away)
}

fn as_minimized(fact: &mut WindowFact) {
    fact.minimized = Some(true);
    fact.visibility.visible = Some(false);
}

fn as_fullscreen(fact: &mut WindowFact) {
    fact.fullscreen = Some(true);
}

fn as_maximized(fact: &mut WindowFact) {
    fact.maximized = Some(true);
}

#[test]
fn state_neutral_selection_relaxes_minimized_fullscreen_maximized_gates() {
    let cases = [
        ("minimized", as_minimized as fn(&mut WindowFact)),
        ("fullscreen", as_fullscreen),
        ("maximized", as_maximized),
    ];
    for (name, mutate) in cases {
        let (neutral_reply, _away) = selection_reply(caps_neutral(), mutate);
        let shown = row(&neutral_reply, "w2")
            .visibility
            .unwrap_or_else(|| panic!("{name} member shows under state-neutral selection"));
        assert!(shown.shown, "{name} member is shown on selection");
        assert_eq!(
            row(&neutral_reply, "w2").visibility_authority,
            ScopeAuthority::Controlled,
            "{name} member is controlled under state-neutral selection"
        );
        // Both flags false keeps the fact gates: any target the lane
        // records is held, never controlled, and no focus is granted
        // for the fact-blocked member.
        let (plain_reply, _away) = selection_reply(caps_plain(), mutate);
        let plain_member = row(&plain_reply, "w2");
        assert!(
            plain_member.visibility.is_none()
                || plain_member.visibility_authority != ScopeAuthority::Controlled,
            "{name} member stays uncontrolled with both flags false"
        );
        // Plain mode may still name a focus target, but it never awaits
        // shown arrival for a fact-blocked member.
        assert!(
            plain_reply
                .focus_request
                .as_ref()
                .is_none_or(|effect| effect.after_shown.is_none()),
            "{name} member earns no await-shown focus with both flags false"
        );
    }
}

#[test]
fn state_neutral_level_minimized_hold_reason_is_not_minimized() {
    // Under state-neutral suppression a minimised fact does not
    // withhold control, so it cannot be the named hold reason when
    // control is withheld for another cause (here: unknown ownership).
    let (mut engine, _home, away, _boot) = two_window_boot(caps_both());
    let _sent = send(
        &mut engine,
        2,
        "w2",
        &away,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
    );
    let mut w2 = sfact("w2", "out-a", 100);
    w2.minimized = Some(true);
    w2.visibility.visible = Some(false);
    w2.owned = None;
    let reply = accepted(
        &mut engine,
        &report(3, vec![sfact("w1", "out-a", 0), w2], None, None, "w1"),
    );
    let member = row(&reply, "w2");
    assert!(
        member.visibility.is_some(),
        "uncontrolled level target still publishes"
    );
    assert_eq!(
        member.visibility_authority,
        ScopeAuthority::Hold(crate::world_report::HoldReason::Unreadable),
        "minimisation did not cause the hold under state-neutral suppression"
    );
}

#[test]
fn state_neutral_selection_minimized_hold_reason_is_not_minimized() {
    // Same causality on the selection lane: unknown ownership
    // withholds control, so the hold is unreadable, not minimized.
    let (mut engine, _home, away, _boot) = two_window_boot(caps_neutral());
    let _sent = send(
        &mut engine,
        2,
        "w2",
        &away,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
    );
    let mut w2 = sfact("w2", "out-a", 100);
    w2.minimized = Some(true);
    w2.visibility.visible = Some(false);
    w2.owned = None;
    let reply = accepted(
        &mut engine,
        &report(
            3,
            vec![sfact("w1", "out-a", 0), w2],
            Some(3),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(away.clone()),
            }),
            "",
        ),
    );
    let member = row(&reply, "w2");
    assert!(
        member.visibility.is_some(),
        "uncontrolled selection target still publishes"
    );
    assert_eq!(
        member.visibility_authority,
        ScopeAuthority::Hold(crate::world_report::HoldReason::Unreadable),
        "minimisation did not cause the hold under state-neutral suppression"
    );
}

#[test]
fn focus_on_suppression_owned_hidden_window_selects_its_workspace_first() {
    let (mut engine, _home, away, _boot) = two_window_boot(caps_both());
    let _sent = send(
        &mut engine,
        2,
        "w2",
        &away,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
    );
    // w1 is focused and fullscreen on the viewed workspace; w2 is the
    // suppression-owned hidden window on the away workspace. Focusing w2
    // selects away first, then grants focus.
    let mut w1 = sfact("w1", "out-a", 0);
    w1.fullscreen = Some(true);
    let mut w2 = sfact("w2", "out-a", 100);
    w2.visibility.visible = Some(false);
    w2.visibility.suppression_owned = Some(true);
    let focused = accepted(
        &mut engine,
        &report(
            3,
            vec![w1.clone(), w2],
            Some(3),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
    );
    let effect = focused
        .focus_request
        .as_ref()
        .expect("focus on the hidden window is granted");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w2"
    );
    assert!(effect.after_shown.is_some(), "focus awaits its show");
    let shown = row(&focused, "w2")
        .visibility
        .expect("selected home shows the focused window");
    assert!(shown.shown);
    // The view really moved: the next plain publication level-hides the
    // fullscreen window left behind on the now-hidden home workspace.
    let later = accepted(
        &mut engine,
        &report(4, vec![w1, sfact("w2", "out-a", 100)], None, None, ""),
    );
    let hide = row(&later, "w1")
        .visibility
        .expect("departed fullscreen member level-hides");
    assert!(!hide.shown);
    assert_eq!(
        row(&later, "w1").visibility_authority,
        ScopeAuthority::Controlled,
        "state-neutral suppression controls the fullscreen hide"
    );
}

#[test]
fn stale_reports_refuse_and_repeats_keep_the_level_revision() {
    let (mut engine, _home, away, _boot) = two_window_boot(caps_level());
    let sent = send(
        &mut engine,
        2,
        "w2",
        &away,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
    );
    let rev = row(&sent, "w2")
        .visibility
        .expect("level hide after send")
        .revision;
    // An older observation sequence refuses outright.
    let stale = report(
        1,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        None,
        None,
        "",
    );
    let (outcome, _) = engine.handle_report(&stale, &[]);
    assert!(
        !matches!(outcome, WorldOutcome::Accepted(_)),
        "stale observation must not publish, got {outcome:?}"
    );
    // A fresh repeat of the same facts re-expresses the same write
    // revision: no write loop.
    let repeated = accepted(
        &mut engine,
        &report(
            3,
            vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
            None,
            None,
            "w1",
        ),
    );
    assert_eq!(
        row(&repeated, "w2")
            .visibility
            .expect("level hide repeats")
            .revision,
        rev
    );
}

fn proving_attempt(operation_id: &str, window: &str, pre: &str, post: &str) -> MemberAttempt {
    MemberAttempt {
        operation_id: operation_id.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: post.to_owned(),
        disposition: FrameSetter::Accepted.into(),
        pre: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(pre.to_owned()),
        }),
        post: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(post.to_owned()),
        }),
        attempt_ms: 7,
    }
}

fn select_ws(
    engine: &mut WorldEngine,
    seq: u64,
    workspace: &str,
    proving: Vec<MemberAttempt>,
) -> crate::world_report::WorldReplyV4 {
    let mut report = report(
        seq,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        Some(seq),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(workspace.to_owned()),
        }),
        "",
    );
    report.member_attempts = proving;
    accepted(engine, &report)
}

fn confirm_sample(obs: u64, shown: bool) -> VisibilitySample {
    VisibilitySample {
        obs,
        lifetime_matched: Some(true),
        visibility: VisibilityFact {
            visible: Some(shown),
            suppression_owned: Some(false),
        },
        minimized: Some(false),
        host_hidden: Some(false),
    }
}

fn vis_confirmed(window: &str, target: bool, rev: u64, post_obs: u64) -> VisibilityAttempt {
    VisibilityAttempt {
        window: WindowId(window.to_owned()),
        target,
        revision: rev,
        path: LastWritePath::Staged,
        disposition: crate::world_report::VisibilityDisposition::Called {
            setter: FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: None,
        post: Some(confirm_sample(post_obs, target)),
    }
}

fn shown_bracket(window: &str, obs: u64, frame: Option<Rect>) -> ArrivalBracket {
    ArrivalBracket {
        window: WindowId(window.to_owned()),
        obs,
        before: confirm_sample(obs, true),
        location: ArrivalLocation::Output {
            out: Some(OutputId("out-a".to_owned())),
        },
        frame,
        after: confirm_sample(obs, true),
    }
}

fn proven_feedback(
    id: &str,
    target: &str,
    revision: u64,
    obs: u64,
    frame: Option<Rect>,
) -> FocusFeedback {
    FocusFeedback {
        id: id.to_owned(),
        target: Some(WindowId(target.to_owned())),
        revision,
        disposition: FocusDisposition::Called {
            setter: FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: None,
        post: Some(WindowId(target.to_owned())),
        foreground_proven: true,
        arrival: vec![shown_bracket(target, obs, frame)],
        attempt_ms: 7,
    }
}

fn plain(
    engine: &mut WorldEngine,
    seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
) -> crate::world_report::WorldReplyV4 {
    accepted(engine, &report(seq, windows, None, None, focused))
}

fn both_facts() -> Vec<WindowFact> {
    vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)]
}

#[test]
fn level_revision_monotonic_across_send_select_flip_and_repeat() {
    let (mut engine, home, away, _boot) = two_window_boot(caps_level());
    // Send away without follow: level hide rev N.
    let sent = send(&mut engine, 2, "w2", &away, both_facts());
    let n = row(&sent, "w2")
        .visibility
        .expect("hide after send")
        .revision;
    assert!(!row(&sent, "w2").visibility.unwrap().shown);
    // Flip to shown by selecting away (proving the send transfer inside
    // the select report so later sends are not flight-blocked), then
    // back to hide by selecting home.
    let shown = select_ws(
        &mut engine,
        3,
        &away,
        vec![proving_attempt("op-2", "w2", &home, &away)],
    );
    let shown_target = row(&shown, "w2")
        .visibility
        .expect("shown after select away");
    assert!(shown_target.shown);
    assert!(shown_target.revision > n, "flip mints a newer revision");
    let hidden = select_ws(&mut engine, 4, &home, vec![]);
    let hidden_target = row(&hidden, "w2")
        .visibility
        .expect("hide after select home");
    assert!(!hidden_target.shown);
    assert!(hidden_target.revision > shown_target.revision);
    // Settle the select-home switch: visibility verdicts for both
    // members plus the proven focus feedback retire the binding and
    // its selection entries. The next publication is level-only.
    let r2 = hidden_target.revision;
    let mut settling = report(5, both_facts(), None, None, "");
    settling.visibility_attempts = vec![
        vis_confirmed("w1", true, r2, 5),
        vis_confirmed("w2", false, r2, 5),
    ];
    let grant = hidden
        .focus_request
        .clone()
        .expect("select-home focus grant");
    let grant_frame = row(&hidden, "w1").effective_frame;
    settling.focus_feedback = vec![proven_feedback(
        &grant.id,
        "w1",
        grant.issued_revision,
        5,
        grant_frame,
    )];
    let settled = accepted(&mut engine, &settling);
    assert_eq!(
        settled.switch_settled.len(),
        1,
        "switch settles: {settled:?}"
    );
    // Level-only publication must keep the latest revision for the
    // unchanged pair: never resurrect the spent send rev N.
    let repeated = plain(&mut engine, 6, both_facts(), "w1");
    let repeated_target = row(&repeated, "w2").visibility.expect("hide repeats");
    assert!(!repeated_target.shown);
    assert_eq!(
        repeated_target.revision, r2,
        "level-only hide keeps selection hide rev {} (send rev was {})",
        r2, n
    );
    // Send away again (already homed there): the unchanged pair still
    // keeps its revision under the level lane.
    let awayward = send(&mut engine, 7, "w2", &away, both_facts());
    let awayward_target = row(&awayward, "w2").visibility.expect("hide away again");
    assert!(!awayward_target.shown);
    assert_eq!(awayward_target.revision, r2);
}

#[test]
fn retained_selection_entry_never_republishes_spent_revision() {
    let (mut engine, home, away, _boot) = two_window_boot(caps_level());
    let _sent = send(&mut engine, 2, "w2", &away, both_facts());
    // Select away: retained entry (home=away, shown, rev R1). The
    // proving attempt settles the setup transfer so the sends below
    // are not flight-blocked.
    let selected = select_ws(
        &mut engine,
        3,
        &away,
        vec![proving_attempt("op-2", "w2", &home, &away)],
    );
    let r1 = row(&selected, "w2")
        .visibility
        .expect("shown on select")
        .revision;
    assert!(row(&selected, "w2").visibility.unwrap().shown);
    // Send back home: level hide at a newer revision R2.
    let homed = send(&mut engine, 4, "w2", &home, both_facts());
    let hide = row(&homed, "w2").visibility.expect("hide back home");
    assert!(!hide.shown);
    assert!(hide.revision > r1, "hide supersedes the selection show");
    // Prove the homeward transfer, then send away again: the matching
    // retained entry must not republish the spent R1; the show follows
    // current home/view at a newer rev.
    let mut proving = report(5, both_facts(), None, None, "");
    proving.member_attempts = vec![proving_attempt("op-4", "w2", &away, &home)];
    let _proved = accepted(&mut engine, &proving);
    let returned = send(&mut engine, 6, "w2", &away, both_facts());
    let show = row(&returned, "w2").visibility.expect("shown back away");
    assert!(show.shown);
    assert!(
        show.revision > hide.revision,
        "republished show rev {} must exceed intervening hide rev {}",
        show.revision,
        hide.revision
    );
}

#[test]
fn stale_entry_with_opposite_shown_repeats_a_stable_revision() {
    let (mut engine, _home, away, _boot) = two_window_boot(caps_level());
    let _sent = send(&mut engine, 2, "w2", &away, both_facts());
    // TEST-ONLY seed: a retained selection entry at w2's own home with
    // the polarity opposite the current view (w2 is homed away, the
    // view is home, so the level pair is hide). The lanes must not
    // disagree about this entry across identical reports: no new
    // revision may be minted per report (apply rule 6, no write loop).
    engine.world.settlement.selection_targets.insert(
        WindowId("w2".to_owned()),
        crate::world_selection::SelectionTarget {
            home: crate::session::DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(away),
            },
            shown: true,
            rev: 1,
        },
    );
    let targets: Vec<(bool, u64)> = (3..=5)
        .map(|seq| {
            let reply = plain(&mut engine, seq, both_facts(), "w1");
            let target = row(&reply, "w2").visibility.expect("level hide repeats");
            (target.shown, target.revision)
        })
        .collect();
    assert!(
        targets.iter().all(|&(shown, _)| !shown),
        "w2 stays hidden on the away workspace: {targets:?}"
    );
    assert!(
        targets.windows(2).all(|pair| pair[0].1 == pair[1].1),
        "identical reports keep one stable revision, no write loop: {targets:?}"
    );
}

#[test]
fn stale_entry_with_different_home_repeats_a_stable_revision() {
    let (mut engine, home, away, _boot) = two_window_boot(caps_level());
    let _sent = send(&mut engine, 2, "w2", &away, both_facts());
    // TEST-ONLY seed: a retained selection entry naming a different
    // home than w2's actual (away) homing. Identical reports must
    // still settle on one stable level revision.
    engine.world.settlement.selection_targets.insert(
        WindowId("w2".to_owned()),
        crate::world_selection::SelectionTarget {
            home: crate::session::DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(home),
            },
            shown: true,
            rev: 1,
        },
    );
    let targets: Vec<(bool, u64)> = (3..=5)
        .map(|seq| {
            let reply = plain(&mut engine, seq, both_facts(), "w1");
            let target = row(&reply, "w2").visibility.expect("level hide repeats");
            (target.shown, target.revision)
        })
        .collect();
    assert!(
        targets.iter().all(|&(shown, _)| !shown),
        "w2 stays hidden on the away workspace: {targets:?}"
    );
    assert!(
        targets.windows(2).all(|pair| pair[0].1 == pair[1].1),
        "identical reports keep one stable revision, no write loop: {targets:?}"
    );
}

#[test]
fn level_revision_never_reused_for_a_different_pair_after_ledger_drop() {
    let (mut engine, home, away, _boot) = two_window_boot(caps_level());
    let sent = send(&mut engine, 2, "w2", &away, both_facts());
    let rev_a = row(&sent, "w2")
        .visibility
        .expect("hide after send")
        .revision;
    // TEST-ONLY seed: a stale opposite-polarity entry forces the
    // pre-pass and level stamps to mint above the issuing revision in
    // one publication (the double-stamp chain).
    engine.world.settlement.selection_targets.insert(
        WindowId("w2".to_owned()),
        crate::world_selection::SelectionTarget {
            home: crate::session::DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(away.clone()),
            },
            shown: true,
            rev: 1,
        },
    );
    let doubled = plain(&mut engine, 3, both_facts(), "w1");
    let rev_b = row(&doubled, "w2")
        .visibility
        .expect("hide after double stamp")
        .revision;
    assert!(!row(&doubled, "w2").visibility.unwrap().shown);
    assert!(rev_b > rev_a, "double stamp mints above the send hide rev");
    // TEST-ONLY simulate the lost-output prune dropping both level
    // ledgers for the live lifetime (never closed).
    engine
        .world
        .settlement
        .level_targets
        .remove(&WindowId("w2".to_owned()));
    engine
        .world
        .settlement
        .selection_targets
        .remove(&WindowId("w2".to_owned()));
    let _ = home;
    // A different pair must never reuse or go below the last
    // published revision for this lifetime. A cross-output external
    // move rehomes w2 in one report (no proving gap for the mint to
    // overtake the spent revision).
    let mut moved = report(
        4,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-b", 800)],
        None,
        None,
        "w1",
    );
    moved.screens.push(screen("out-b", 800));
    let reply = accepted(&mut engine, &moved);
    let target = row(&reply, "w2").visibility.expect("shown on out-b");
    assert!(target.shown, "w2 shows on its new output view");
    assert!(
        target.revision > rev_b,
        "different pair mints strictly newer than spent rev {rev_b}, got {}",
        target.revision
    );
}

#[test]
fn transient_follows_root_across_outputs() {
    let mut engine = engine_with_caps(caps_level());
    let mut boot_report = report(1, vec![sfact("w1", "out-a", 0)], None, None, "");
    boot_report.screens.push(screen("out-b", 800));
    let boot = accepted(&mut engine, &boot_report);
    let ring_b = ring_ids(&boot, "out-b");
    assert!(!ring_b.is_empty(), "second output boots a ring: {ring_b:?}");
    // The second output boots with only its view workspace; the
    // transient follows the root onto it and shows there.
    let away_b = ring_b[0].clone();
    let mut w2 = sfact("w2", "out-a", 100);
    transient(&mut w2, "w1");
    let facts = || vec![sfact("w1", "out-a", 0), w2.clone()];
    let mut introduced_report = report(2, facts(), None, None, "");
    introduced_report.screens.push(screen("out-b", 800));
    let _introduced = accepted(&mut engine, &introduced_report);
    let mut send_report = report(
        3,
        facts(),
        Some(3),
        Some(WorldCommand::Send {
            window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            target_output: OutputId("out-b".to_owned()),
            target_workspace: WorkspaceId(away_b.clone()),
            follow: false,
        }),
        "w1",
    );
    send_report.screens.push(screen("out-b", 800));
    let _sent = accepted(&mut engine, &send_report);
    // Arrival: the adapter now reports both windows on the new output.
    let mut w2_b = sfact("w2", "out-b", 900);
    transient(&mut w2_b, "w1");
    let mut later_report = report(4, vec![sfact("w1", "out-b", 800), w2_b], None, None, "");
    later_report.screens.push(screen("out-b", 800));
    let later = accepted(&mut engine, &later_report);
    let member = row(&later, "w2");
    assert_eq!(
        member.workspace, away_b,
        "transient crosses outputs with its root"
    );
    let target = member
        .visibility
        .expect("transient follows root visibility cross-output");
    assert!(target.shown, "shown on the root's cross-output view home");
}

#[test]
fn transient_chain_deeper_than_three_follows_root() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let chain: Vec<WindowFact> = {
        let mut facts = vec![sfact("w1", "out-a", 0)];
        for (index, owner) in [(2, "w1"), (3, "w2"), (4, "w3"), (5, "w4")] {
            let mut fact = sfact(&format!("w{index}"), "out-a", index * 100);
            transient(&mut fact, owner);
            facts.push(fact);
        }
        facts
    };
    let introduced = accepted(&mut engine, &report(2, chain.clone(), None, None, ""));
    for window in ["w2", "w3", "w4", "w5"] {
        assert_eq!(
            row(&introduced, window).workspace,
            home,
            "{window} takes root home through the chain"
        );
    }
    let _sent = send(&mut engine, 3, "w1", &away, chain.clone());
    let later = plain(&mut engine, 4, chain.clone(), "");
    let repeated = plain(&mut engine, 5, chain, "");
    for window in ["w2", "w3", "w4", "w5"] {
        let member = row(&later, window);
        assert_eq!(member.workspace, away, "{window} moved with its root");
        let target = member
            .visibility
            .expect("deep transient hides on hidden root home");
        assert!(!target.shown, "{window} follows root visibility");
        assert_eq!(
            row(&repeated, window)
                .visibility
                .map(|target| target.revision),
            Some(target.revision),
            "{window} keeps a stable revision (no write loop)"
        );
    }
}

#[test]
fn broken_root_transient_stays_shown_when_its_root_is_sent_away() {
    let mut engine = engine_with_caps(caps_level());
    let mut w1 = sfact("w1", "out-a", 0);
    transient(&mut w1, "w2");
    let mut w2 = sfact("w2", "out-a", 100);
    transient(&mut w2, "w1");
    let boot = accepted(
        &mut engine,
        &report(1, vec![w1.clone(), w2.clone()], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let _sent = send(&mut engine, 2, "w1", &away, vec![w1.clone(), w2.clone()]);
    let later = plain(&mut engine, 3, vec![w1, w2], "");
    let member = row(&later, "w2");
    let _ = home;
    assert!(
        member.visibility.is_none(),
        "broken-root transient stays shown: no controlled hide"
    );
}

#[test]
fn focus_on_known_minimized_suppression_owned_window_refuses_until_unminimised() {
    // User 2026-12-25: core cannot yet ask a host to unminimise, so
    // an explicit `focus` on a window core knows is minimised
    // (owned suppression, hidden home) refuses with nothing changed:
    // no selection, no focus grant, no recorded focus. Once the
    // host reports it unminimised, the same command selects its
    // workspace and focuses it as normal.
    let (mut engine, home, away, _boot) = two_window_boot(caps_both());
    let _sent = send(&mut engine, 2, "w2", &away, both_facts());
    assert_eq!(
        engine.logical_view("out-a").as_deref(),
        Some(home.as_str()),
        "setup: w2 sent away without follow, home stays shown"
    );
    let mut w2 = sfact("w2", "out-a", 100);
    w2.minimized = Some(true);
    w2.visibility.visible = Some(false);
    w2.visibility.suppression_owned = Some(true);
    let (outcome, dispositions) = engine.handle_report(
        &report(
            3,
            vec![sfact("w1", "out-a", 0), w2],
            Some(3),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
        &[],
    );
    let refused = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted reply with refused command, got {other:?}"),
    };
    assert!(
        matches!(
            dispositions.first().map(|d| &d.disposition),
            Some(crate::world_report::CommandDisposition::Refused(_))
        ),
        "known-minimised owned-suppression focus must refuse, got {dispositions:?}"
    );
    assert!(
        refused.focus_request.is_none(),
        "refused focus names no window: {refused:?}"
    );
    assert_eq!(
        engine.logical_view("out-a").as_deref(),
        Some(home.as_str()),
        "refused focus selects nothing"
    );
    assert_ne!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("w2".to_owned())),
        "refused focus records no focus memory"
    );
    let later = plain(&mut engine, 4, both_facts(), "");
    assert_eq!(
        engine.logical_view("out-a").as_deref(),
        Some(home.as_str()),
        "refused focus leaves the view unchanged"
    );
    assert!(
        row(&later, "w1")
            .visibility
            .map(|v| v.shown)
            .unwrap_or(true),
        "w1 stays shown on the unselected-from home: {later:?}"
    );
    assert_eq!(row(&later, "w2").workspace, away, "w2 keeps its home");

    // The host unminimises the window itself and reports it back;
    // the same explicit focus now switches and focuses normally.
    let mut w2 = sfact("w2", "out-a", 100);
    w2.minimized = Some(false);
    w2.visibility.visible = Some(false);
    w2.visibility.suppression_owned = Some(true);
    let (outcome, dispositions) = engine.handle_report(
        &report(
            5,
            vec![sfact("w1", "out-a", 0), w2],
            Some(5),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
        &[],
    );
    let focused = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted reply, got {other:?}"),
    };
    assert!(
        matches!(
            dispositions.first().map(|d| &d.disposition),
            Some(crate::world_report::CommandDisposition::Executed(_))
        ),
        "unminimised owned-suppression focus must execute, got {dispositions:?}"
    );
    let effect = focused
        .focus_request
        .as_ref()
        .expect("unminimised focus is granted after its workspace shows");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w2"
    );
    assert!(effect.after_shown.is_some(), "focus awaits its show");
    assert_eq!(
        engine.logical_view("out-a").as_deref(),
        Some(away.as_str()),
        "unminimised focus selects w2's workspace"
    );
}

#[test]
fn focus_on_unknown_minimized_suppression_owned_window_keeps_selection_lane() {
    // Unknown minimised state is not known-minimised: the
    // owned-suppression lane keeps today's handling (select the
    // workspace and grant the awaited focus).
    let (mut engine, _home, away, _boot) = two_window_boot(caps_both());
    let _sent = send(&mut engine, 2, "w2", &away, both_facts());
    let mut w2 = sfact("w2", "out-a", 100);
    w2.minimized = None;
    w2.visibility.visible = Some(false);
    w2.visibility.suppression_owned = Some(true);
    let (outcome, dispositions) = engine.handle_report(
        &report(
            3,
            vec![sfact("w1", "out-a", 0), w2],
            Some(3),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
        &[],
    );
    let focused = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted reply, got {other:?}"),
    };
    assert!(
        matches!(
            dispositions.first().map(|d| &d.disposition),
            Some(crate::world_report::CommandDisposition::Executed(_))
        ),
        "unknown-minimised focus keeps today's lane, got {dispositions:?}"
    );
    let effect = focused
        .focus_request
        .as_ref()
        .expect("unknown-minimised focus is granted");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w2"
    );
    // Today's handling, kept: route eligibility holds on the unknown
    // fact, so the grant is not awaited on the show.
    assert!(
        effect.after_shown.is_none(),
        "unknown-minimised focus is not awaited on its show today"
    );
    assert_eq!(
        engine.logical_view("out-a").as_deref(),
        Some(away.as_str()),
        "unknown-minimised focus selects w2's workspace"
    );
}

#[test]
fn click_route_never_names_minimised_remembered_window() {
    // D9 invariant, unchanged-view click route: the remembered window
    // on the current workspace is user-minimised there, so the click
    // grant must not name it (no sibling is required to exist).
    let (mut engine, home, _away, _boot) = two_window_boot(caps_both());
    let _ = plain(&mut engine, 2, both_facts(), "w1");
    let mut w1 = sfact("w1", "out-a", 0);
    w1.minimized = Some(true);
    w1.visibility.visible = Some(false);
    let clicked = accepted(
        &mut engine,
        &report(
            3,
            vec![w1, sfact("w2", "out-a", 100)],
            Some(3),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(home),
            }),
            "",
        ),
    );
    assert!(
        clicked.focus_request.as_ref().map(|f| f
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str())
            != Some("w1"),
        "click route never names a known-minimised window (D9): {clicked:?}"
    );
}

#[test]
fn send_follow_never_names_minimised_window() {
    // D9 invariant, send-follow route: following a known-minimised
    // sent window never publishes a focus request naming it.
    let (mut engine, _home, away, _boot) = two_window_boot(caps_both());
    let mut w2 = sfact("w2", "out-a", 100);
    w2.minimized = Some(true);
    w2.visibility.visible = Some(false);
    let sent = accepted(
        &mut engine,
        &report(
            2,
            vec![sfact("w1", "out-a", 0), w2],
            Some(2),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(away),
                follow: true,
            }),
            "w1",
        ),
    );
    assert!(
        sent.focus_request.as_ref().map(|f| f
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str())
            != Some("w2"),
        "send-follow never names a known-minimised window (D9): {sent:?}"
    );
}

#[test]
fn focus_owned_suppressed_selects_first_in_shared_mode() {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        caps_both(),
        vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("generation");
    let boot = plain(&mut engine, 1, both_facts(), "");
    let ring = ring_ids(&boot, "out-a");
    assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
    let away = ring[1].clone();
    let _sent = send(&mut engine, 2, "w2", &away, both_facts());
    let mut w2 = sfact("w2", "out-a", 100);
    w2.visibility.visible = Some(false);
    w2.visibility.suppression_owned = Some(true);
    let focused = accepted(
        &mut engine,
        &report(
            3,
            vec![sfact("w1", "out-a", 0), w2],
            Some(3),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
    );
    let effect = focused
        .focus_request
        .as_ref()
        .expect("shared-mode owned-suppression focus is granted");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w2"
    );
    assert!(effect.after_shown.is_some(), "focus awaits its show");
    let shown = row(&focused, "w2")
        .visibility
        .expect("selected home shows the focused window");
    assert!(shown.shown);
    let later = plain(&mut engine, 4, both_facts(), "");
    assert!(!row(&later, "w1").visibility.expect("w1 hides").shown);
}

fn boot_and_send_away(
    caps: HostCapabilities,
    facts: Vec<WindowFact>,
    away_names: &[&str],
) -> (WorldEngine, String, String) {
    let mut engine = engine_with_caps(caps);
    let boot = accepted(&mut engine, &report(1, facts.clone(), None, None, ""));
    let ring = ring_ids(&boot, "out-a");
    assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    for (seq, name) in (2..).zip(away_names) {
        let _ = send(&mut engine, seq, name, &away, facts.clone());
    }
    (engine, home, away)
}

fn away_hidden(fact: &mut WindowFact) {
    fact.visibility.visible = Some(false);
    fact.visibility.suppression_owned = Some(true);
}

fn member_names(reply: &crate::world_report::WorldReplyV4) -> Vec<String> {
    reply
        .focus_request
        .as_ref()
        .and_then(|effect| effect.after_shown.as_ref())
        .map(|after| after.members.iter().map(|m| m.win.0.clone()).collect())
        .unwrap_or_default()
}

#[test]
fn scoped_pick_excludes_unrelated_sibling_but_switch_waits_for_it() {
    let facts = vec![
        sfact("w1", "out-a", 0),
        sfact("w2", "out-a", 100),
        sfact("w3", "out-a", 200),
    ];
    let (mut engine, home, away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut w2 = sfact("w2", "out-a", 100);
    away_hidden(&mut w2);
    let mut w3 = sfact("w3", "out-a", 200);
    away_hidden(&mut w3);
    let focused = accepted(
        &mut engine,
        &report(
            4,
            vec![sfact("w1", "out-a", 0), w2, w3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
    );
    let effect = focused
        .focus_request
        .as_ref()
        .expect("scoped pick is granted");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w2"
    );
    assert_eq!(
        member_names(&focused),
        vec!["w2".to_owned()],
        "unrelated sibling w3 must not gate pick readiness"
    );
    let after = effect.after_shown.as_ref().expect("awaited on show");
    assert!(
        after
            .selected
            .iter()
            .any(|s| s.out.0 == "out-a" && s.ws == away),
        "destination view stays in the focus proof: {after:?}"
    );
    assert!(
        after
            .departing
            .iter()
            .any(|s| s.out.0 == "out-a" && s.ws == home),
        "departing view stays recorded: {after:?}"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .values()
        .next()
        .expect("retained binding")
        .clone();
    assert!(binding.scoped_pick);
    assert!(
        binding.switch_members.iter().any(|m| m.window.0 == "w3"),
        "switch settlement still owns the sibling: {:?}",
        binding.switch_members
    );
    // Focus proof over the target alone: proven feedback plus target
    // and departing-hide verdicts latch arrival-ready, but the switch
    // does not settle while sibling w3 has no verdict.
    let rev = focused.state_revision;
    let grant_frame = row(&focused, "w2").effective_frame;
    let mut w3_stuck = sfact("w3", "out-a", 999);
    w3_stuck.visibility.visible = Some(true);
    let mut proving = report(
        5,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3_stuck],
        None,
        None,
        "",
    );
    proving.visibility_attempts = vec![
        vis_confirmed("w1", false, rev, 5),
        vis_confirmed("w2", true, rev, 5),
    ];
    proving.focus_feedback = vec![proven_feedback(
        &effect.id,
        "w2",
        effect.issued_revision,
        5,
        grant_frame,
    )];
    let arrived = accepted(&mut engine, &proving);
    assert!(
        arrived.switch_settled.is_empty(),
        "switch must not settle early: {arrived:?}"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .values()
        .next()
        .expect("binding survives sibling");
    assert!(binding.arrival_ready, "target alone proves arrival");
    // The sibling's correlated failed verdict settles the switch as
    // completed-with-failures, focus still proven.
    let mut failed_w3 = vis_confirmed("w3", true, rev, 6);
    failed_w3.post.as_mut().unwrap().visibility.visible = Some(false);
    let mut settling = report(
        6,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w2", "out-a", 100),
            sfact("w3", "out-a", 200),
        ],
        None,
        None,
        "",
    );
    settling.visibility_attempts = vec![failed_w3];
    let settled = accepted(&mut engine, &settling);
    assert_eq!(settled.switch_settled.len(), 1, "one terminal: {settled:?}");
    let event = &settled.switch_settled[0];
    assert_eq!(
        event.outcome,
        crate::world_report::SwitchOutcome::CompletedWithFailures
    );
    assert_eq!(event.failed, vec![WindowId("w3".to_owned())]);
    assert_eq!(event.focus, crate::world_report::SwitchFocus::Proven);
}

#[test]
fn scoped_pick_observed_proof_latched_before_unrelated_sibling_arrives() {
    // Finding 3: the scoped target is observed focused at its frozen
    // frame with no focus_feedback while unrelated sibling w3's switch
    // verdict is still pending. That actual proof must latch and retire
    // the pending request before the all-member terminal gate, so a
    // later user foreground move elsewhere cannot erase it: when the
    // sibling finally arrives the switch completes Proven.
    let (mut engine, focused) = sibling_grant();
    let rev = focused.state_revision;
    let frame2 = row(&focused, "w2").effective_frame;
    let mut w1 = sfact("w1", "out-a", 0);
    away_hidden(&mut w1);
    let mut w2 = sfact("w2", "out-a", 100);
    w2.rect = frame2;
    let mut w3 = sfact("w3", "out-a", 200);
    w3.visibility.visible = Some(false);
    let mut proving = report(5, vec![w1, w2, w3], None, None, "w2");
    proving.visibility_attempts = vec![
        vis_confirmed("w1", false, rev, 5),
        vis_confirmed("w2", true, rev, 5),
    ];
    let home = focused
        .workspaces
        .iter()
        .find(|w| w.order == 0)
        .expect("home row")
        .id
        .clone();
    let away = focused
        .workspaces
        .iter()
        .find(|w| w.order == 1)
        .expect("away row")
        .id
        .clone();
    proving.member_attempts = vec![
        proving_attempt("op-2", "w2", &home, &away),
        proving_attempt("op-3", "w3", &home, &away),
    ];
    let arrived = accepted(&mut engine, &proving);
    assert!(
        arrived.switch_settled.is_empty(),
        "switch still waits for sibling w3: {arrived:?}"
    );
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "observed scoped proof must retire the pending focus request before the all-member gate"
    );
    // The user foreground moves elsewhere before the sibling arrives;
    // the sibling then confirms. The latched historical proof must
    // still complete the switch as Proven, not hold forever.
    let mut settling = report(
        6,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w2", "out-a", 100),
            sfact("w3", "out-a", 200),
        ],
        None,
        None,
        "w1",
    );
    if let Some(w2) = settling.windows.iter_mut().find(|w| w.window.0 == "w2") {
        w2.rect = frame2;
    }
    settling.visibility_attempts = vec![vis_confirmed("w3", true, rev, 6)];
    let settled = accepted(&mut engine, &settling);
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("w1".to_owned())),
        "the later foreground choice owns the cursor"
    );
    assert_eq!(settled.switch_settled.len(), 1, "terminal: {settled:?}");
    assert_eq!(
        settled.switch_settled[0].focus,
        crate::world_report::SwitchFocus::Proven,
        "latched observed proof survives the later user move: {:?}",
        settled.switch_settled[0]
    );
    assert_eq!(
        settled.switch_settled[0].outcome,
        crate::world_report::SwitchOutcome::Complete
    );
}

#[test]
fn scoped_pick_retains_modal_family_and_parent() {
    // Target is one modal child of w2; parent w2 and sibling modal
    // child w4 join the family, unrelated w1 (home) does not.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let mut w4 = sfact("w4", "out-a", 300);
    transient(&mut w4, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3, w4];
    let (mut engine, _home, _away) = boot_and_send_away(caps_both(), facts, &["w2", "w3", "w4"]);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    away_hidden(&mut f3);
    let mut f2 = sfact("w2", "out-a", 100);
    away_hidden(&mut f2);
    let mut f4 = sfact("w4", "out-a", 300);
    transient(&mut f4, "w2");
    away_hidden(&mut f4);
    let focused = accepted(
        &mut engine,
        &report(
            5,
            vec![sfact("w1", "out-a", 0), f2, f3, f4],
            Some(5),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
    );
    assert_eq!(
        member_names(&focused),
        vec!["w2".to_owned(), "w3".to_owned(), "w4".to_owned()],
        "modal parent, target and modal sibling all gate the pick"
    );
}

#[test]
fn scoped_pick_unreadable_modal_dialog_joins_known_family() {
    // w3 is transient to w2 with a known owner link, but its modal
    // fact is unreadable. That known dialog evidence must join the
    // family: dropping it would let the pick prove focus while a
    // known dialog of the target is still stuck.
    let mut w3 = sfact("w3", "out-a", 200);
    w3.transient = Some(true);
    w3.modal = None;
    w3.owner = Some(WindowId("w2".to_owned()));
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let (mut engine, _home, _away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut w2 = sfact("w2", "out-a", 100);
    away_hidden(&mut w2);
    let mut f3 = sfact("w3", "out-a", 200);
    f3.transient = Some(true);
    f3.modal = None;
    f3.owner = Some(WindowId("w2".to_owned()));
    away_hidden(&mut f3);
    let focused = accepted(
        &mut engine,
        &report(
            4,
            vec![sfact("w1", "out-a", 0), w2, f3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
    );
    assert_eq!(
        member_names(&focused),
        vec!["w2".to_owned(), "w3".to_owned()],
        "unreadable modal dialog with known owner joins the family; focus={:?}",
        focused.focus_request
    );
}

fn modal_family_grant(target_unreadable: bool) -> (WorldEngine, crate::world_report::WorldReplyV4) {
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    if target_unreadable {
        w3.modal = None;
    }
    let mut w4 = sfact("w4", "out-a", 300);
    transient(&mut w4, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3, w4];
    let (mut engine, _home, _away) = boot_and_send_away(caps_both(), facts, &["w2", "w3", "w4"]);
    let hidden = |fact: &mut WindowFact| {
        transient(fact, "w2");
        away_hidden(fact);
    };
    let mut f3 = sfact("w3", "out-a", 200);
    hidden(&mut f3);
    if target_unreadable {
        f3.modal = None;
    }
    let mut f2 = sfact("w2", "out-a", 100);
    away_hidden(&mut f2);
    let mut f4 = sfact("w4", "out-a", 300);
    hidden(&mut f4);
    let focused = accepted(
        &mut engine,
        &report(
            5,
            vec![sfact("w1", "out-a", 0), f2, f3, f4],
            Some(5),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
    );
    (engine, focused)
}

fn retained_binding(engine: &WorldEngine) -> crate::world_selection::RetainedSelection {
    engine
        .world
        .settlement
        .retained_selection
        .values()
        .next()
        .expect("retained binding")
        .clone()
}

fn sibling_grant() -> (WorldEngine, crate::world_report::WorldReplyV4) {
    let facts = vec![
        sfact("w1", "out-a", 0),
        sfact("w2", "out-a", 100),
        sfact("w3", "out-a", 200),
    ];
    let (mut engine, _home, _away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut w2 = sfact("w2", "out-a", 100);
    away_hidden(&mut w2);
    let mut w3 = sfact("w3", "out-a", 200);
    away_hidden(&mut w3);
    let focused = accepted(
        &mut engine,
        &report(
            4,
            vec![sfact("w1", "out-a", 0), w2, w3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
    );
    (engine, focused)
}

#[test]
fn scoped_pick_stuck_modal_member_withholds_proof_until_family_arrives() {
    let (mut engine, focused) = modal_family_grant(false);
    let effect = focused.focus_request.clone().expect("grant");
    let rev = focused.state_revision;
    let frames: std::collections::BTreeMap<String, Option<Rect>> = ["w2", "w3", "w4"]
        .iter()
        .map(|w| (w.to_string(), row(&focused, w).effective_frame))
        .collect();
    let f2 = sfact("w2", "out-a", 100);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    let mut f4 = sfact("w4", "out-a", 300);
    transient(&mut f4, "w2");
    away_hidden(&mut f4);
    let mut stuck = report(6, vec![sfact("w1", "out-a", 0), f2, f3, f4], None, None, "");
    stuck.visibility_attempts = vec![
        vis_confirmed("w1", false, rev, 6),
        vis_confirmed("w2", true, rev, 6),
        vis_confirmed("w3", true, rev, 6),
    ];
    let stuck_reply = accepted(&mut engine, &stuck);
    assert!(
        stuck_reply.switch_settled.is_empty(),
        "stuck modal sibling w4 must withhold settlement: {stuck_reply:?}"
    );
    let binding = retained_binding(&engine);
    assert!(!binding.arrival_ready, "no focus proof while w4 is stuck");
    assert!(
        !binding
            .switch_evidence
            .contains_key(&WindowId("w4".to_owned())),
        "w4 has no verdict yet: {:?}",
        binding.switch_evidence
    );
    // Recovery: every family member shown, correlated verdicts plus a
    // proven bracket per member settle the full switch.
    let g2 = sfact("w2", "out-a", 100);
    let mut g3 = sfact("w3", "out-a", 200);
    transient(&mut g3, "w2");
    let mut g4 = sfact("w4", "out-a", 300);
    transient(&mut g4, "w2");
    let mut recovery = report(
        7,
        vec![sfact("w1", "out-a", 0), g2.clone(), g3.clone(), g4.clone()],
        None,
        None,
        "",
    );
    recovery.visibility_attempts = vec![
        vis_confirmed("w1", false, rev, 7),
        vis_confirmed("w2", true, rev, 7),
        vis_confirmed("w3", true, rev, 7),
        vis_confirmed("w4", true, rev, 7),
    ];
    // Frameless frozen members still require a live bracket frame.
    let live_frame = |w: &str, x: i32| frames[w].unwrap_or_else(|| rect(x, 0, 40, 90));
    let mut feedback = proven_feedback(
        &effect.id,
        "w3",
        effect.issued_revision,
        7,
        Some(live_frame("w3", 200)),
    );
    feedback
        .arrival
        .push(shown_bracket("w2", 7, Some(live_frame("w2", 100))));
    feedback
        .arrival
        .push(shown_bracket("w4", 7, Some(live_frame("w4", 300))));
    recovery.focus_feedback = vec![feedback];
    let settled = accepted(&mut engine, &recovery);
    assert_eq!(settled.switch_settled.len(), 1, "one terminal: {settled:?}");
    assert_eq!(
        settled.switch_settled[0].outcome,
        crate::world_report::SwitchOutcome::Complete,
        "event: {:?}",
        settled.switch_settled[0]
    );
    assert_eq!(
        settled.switch_settled[0].focus,
        crate::world_report::SwitchFocus::Proven
    );
    assert!(settled.switch_settled[0].failed.is_empty());
    let _ = (g2, g3, g4);
}

#[test]
fn scoped_pick_unreadable_modal_target_keeps_known_parent() {
    let (_engine, focused) = modal_family_grant(true);
    assert_eq!(
        member_names(&focused),
        vec!["w2".to_owned(), "w3".to_owned(), "w4".to_owned()],
        "unreadable modal target still roots at its known parent w2"
    );
}

#[test]
fn scoped_pick_unreadable_nested_target_roots_at_ultimate_ancestor() {
    // Z (unreadable modal) -> M (modal) -> R; S (modal) -> M. The
    // whole known family roots at R, not at the first modal ancestor.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let mut w4 = sfact("w4", "out-a", 300);
    transient(&mut w4, "w3");
    let mut w5 = sfact("w5", "out-a", 400);
    w5.transient = Some(true);
    w5.modal = None;
    w5.owner = Some(WindowId("w3".to_owned()));
    let facts = vec![
        sfact("w1", "out-a", 0),
        sfact("w2", "out-a", 100),
        w3,
        w4,
        w5,
    ];
    let (mut engine, _home, _away) =
        boot_and_send_away(caps_both(), facts, &["w2", "w3", "w4", "w5"]);
    let mut f2 = sfact("w2", "out-a", 100);
    away_hidden(&mut f2);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    away_hidden(&mut f3);
    let mut f4 = sfact("w4", "out-a", 300);
    transient(&mut f4, "w3");
    away_hidden(&mut f4);
    let mut f5 = sfact("w5", "out-a", 400);
    f5.transient = Some(true);
    f5.modal = None;
    f5.owner = Some(WindowId("w3".to_owned()));
    away_hidden(&mut f5);
    let focused = accepted(
        &mut engine,
        &report(
            6,
            vec![sfact("w1", "out-a", 0), f2, f3, f4, f5],
            Some(6),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w5".to_owned())),
            }),
            "w1",
        ),
    );
    assert_eq!(
        member_names(&focused),
        vec![
            "w2".to_owned(),
            "w3".to_owned(),
            "w4".to_owned(),
            "w5".to_owned()
        ],
        "nested unreadable target roots at ultimate ancestor R=w2; focus={:?}",
        focused.focus_request
    );
}

#[test]
fn scoped_pick_broken_target_chain_never_scopes_to_singleton() {
    // Target's modal root is held at grant: its chain is broken.
    // Scoping must never collapse to the singleton target; the
    // fail-closed outcome is unscoped/no singleton proof.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let (mut engine, _home, _away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    away_hidden(&mut f3);
    let mut grant = report(
        4,
        vec![sfact("w1", "out-a", 0), f3],
        Some(4),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
        }),
        "w1",
    );
    grant.held_windows = vec![HeldWindowRow {
        window: WindowId("w2".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    let focused = accepted(&mut engine, &grant);
    let names = member_names(&focused);
    assert!(
        names.len() != 1 || names[0] != "w3",
        "broken chain must not scope to the singleton target; focus={:?}",
        focused.focus_request
    );
    if let Some(binding) = engine.world.settlement.retained_selection.values().next() {
        assert!(
            !binding.scoped_pick,
            "broken family never scopes (focusless or unscoped): {binding:?}"
        );
    }
}

fn assert_withheld_target_clears_pending_and_cursor(variant: &str) {
    // Item 1: level suppression, non-host-owned. w1 shown on home;
    // w2/w3 on away, readable, not excluded/held/minimised. w3 is
    // focused cross-workspace. Eligibility for w3 is true, so the
    // pending selection carries focus=w3; at freeze its owner chain
    // is broken (modal cycle, or separately a missing owner), the
    // freeze branch clears the matching pending_focus, and the
    // logical cursor must not stay on the withheld target.
    let facts = vec![
        sfact("w1", "out-a", 0),
        sfact("w2", "out-a", 100),
        sfact("w3", "out-a", 200),
    ];
    let (mut engine, _home, away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut w2 = sfact("w2", "out-a", 100);
    away_hidden(&mut w2);
    let mut w3 = sfact("w3", "out-a", 200);
    away_hidden(&mut w3);
    if variant == "modal-cycle" {
        transient(&mut w2, "w3");
        transient(&mut w3, "w2");
    } else {
        transient(&mut w3, "w-missing");
    }
    let focused = accepted(
        &mut engine,
        &report(
            4,
            vec![sfact("w1", "out-a", 0), w2, w3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
    );
    let away_key = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(away.clone()),
    };
    let eligible = engine.tx(|tx| {
        tx.selection_route_eligible(&WindowId("w3".to_owned()), &away_key, &BTreeSet::new())
    });
    assert!(
        eligible,
        "{variant}: w3 itself must be route-eligible (branch taken is the freeze withhold, not ineligibility); focus_request={:?} pending={:?} cursor={:?}",
        focused.focus_request,
        engine.world.focus.pending_focus,
        engine.world.focus.logical_focus_cursor
    );
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "{variant}: freeze must clear the matching pending_focus; pending={:?} cursor={:?} focus_request={:?}",
        engine.world.focus.pending_focus,
        engine.world.focus.logical_focus_cursor,
        focused.focus_request
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("w1".to_owned())),
        "{variant}: withheld w3 must not own the cursor; observed foreground w1 reseeds it; focus_request={:?} bindings={:?}",
        focused.focus_request,
        engine.world.settlement.retained_selection
    );
    assert!(
        focused.focus_request.is_none(),
        "{variant}: withheld focus publishes no effect; got {:?}",
        focused.focus_request
    );
}

#[test]
fn scoped_pick_withheld_target_modal_cycle_clears_pending_and_cursor() {
    assert_withheld_target_clears_pending_and_cursor("modal-cycle");
}

#[test]
fn scoped_pick_withheld_target_missing_owner_clears_pending_and_cursor() {
    assert_withheld_target_clears_pending_and_cursor("missing-owner");
}

#[test]
fn scoped_pick_ineligible_broken_chain_publishes_no_ungated_focus() {
    // Item 2: w2 modal owner of w3 on away, w1 on home. The same
    // grant report puts w2 in held_windows, fencing away into held
    // scopes, so selection_route_eligible(w3) is false. The broken
    // owner chain must still withhold the focus effect (no ungated
    // current publication) while the focusless switch stands.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let (mut engine, _home, away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    away_hidden(&mut f3);
    let mut grant = report(
        4,
        vec![sfact("w1", "out-a", 0), f3],
        Some(4),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
        }),
        "w1",
    );
    grant.held_windows = vec![HeldWindowRow {
        window: WindowId("w2".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    let focused = accepted(&mut engine, &grant);
    let away_key = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(away.clone()),
    };
    let eligible = engine.tx(|tx| {
        tx.selection_route_eligible(
            &WindowId("w3".to_owned()),
            &away_key,
            &BTreeSet::from([away_key.clone()]),
        )
    });
    assert!(
        !eligible,
        "held away scope must make w3 route-ineligible; focus_request={:?}",
        focused.focus_request
    );
    assert!(
        focused.focus_request.is_none(),
        "broken owner chain (held w2) must not publish an ungated focus effect; got {:?} pending={:?} cursor={:?} bindings={:?}",
        focused.focus_request,
        engine.world.focus.pending_focus,
        engine.world.focus.logical_focus_cursor,
        engine.world.settlement.retained_selection
    );
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "no pending focus may survive the withheld ineligible grant; pending={:?} cursor={:?}",
        engine.world.focus.pending_focus,
        engine.world.focus.logical_focus_cursor
    );
    assert_ne!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("w3".to_owned())),
        "withheld w3 must not own the cursor; cursor={:?}",
        engine.world.focus.logical_focus_cursor
    );
    // Redelivery of the same command_seq 4 on owner recovery (w2
    // present and unheld) must not execute: the withheld grant
    // consumed the sequence, even though it published no effect.
    let mut r2 = sfact("w2", "out-a", 100);
    away_hidden(&mut r2);
    let mut r3 = sfact("w3", "out-a", 200);
    transient(&mut r3, "w2");
    away_hidden(&mut r3);
    let (replay_outcome, _) = engine.handle_report(
        &report(
            5,
            vec![sfact("w1", "out-a", 0), r2, r3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
        &[],
    );
    let replayed = match replay_outcome {
        WorldOutcome::CommandConsumed(reply) => reply,
        other => panic!("redelivered seq 4 must be CommandConsumed, got {other:?}"),
    };
    assert!(
        replayed.command_consumed,
        "replay reply is command_consumed"
    );
    assert!(
        replayed.focus_request.is_none(),
        "redelivered seq 4 after recovery must not focus; got {:?} highwater={:?}",
        replayed.focus_request,
        engine.world.command_highwater
    );
    assert_eq!(
        engine.world.command_highwater,
        Some(4),
        "withheld seq 4 must sit on the high-watermark"
    );
    assert_ne!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("w3".to_owned())),
        "redelivered seq 4 must not move the cursor to w3; cursor={:?}",
        engine.world.focus.logical_focus_cursor
    );
    // A fresh sequence after recovery focuses normally.
    let mut n2 = sfact("w2", "out-a", 100);
    away_hidden(&mut n2);
    let mut n3 = sfact("w3", "out-a", 200);
    transient(&mut n3, "w2");
    away_hidden(&mut n3);
    let fresh = accepted(
        &mut engine,
        &report(
            6,
            vec![sfact("w1", "out-a", 0), n2, n3],
            Some(5),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
    );
    let effect = fresh
        .focus_request
        .as_ref()
        .expect("fresh seq 5 after recovery must focus w3");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w3",
        "fresh seq 5 focuses w3"
    );
    assert_eq!(
        engine.world.command_highwater,
        Some(5),
        "fresh seq 5 consumed"
    );
}

#[test]
fn batched_newer_focus_on_other_output_keeps_cursor_over_broken_scoped_pick() {
    // Seq 11 supersedes seq 10's focus effect before freeze, but
    // the earlier broken-chain pick still selects its workspace.
    let mut engine = engine_with_caps(caps_both());
    let mut w3boot = sfact("w3", "out-a", 200);
    transient(&mut w3boot, "w2");
    let boot_facts = vec![
        sfact("w1", "out-a", 0),
        sfact("w2", "out-a", 100),
        w3boot,
        sfact("w4", "out-b", 0),
    ];
    let mut boot_report = report(1, boot_facts.clone(), None, None, "");
    boot_report.screens.push(screen("out-b", 800));
    let boot = accepted(&mut engine, &boot_report);
    let ring_a = ring_ids(&boot, "out-a");
    let away = ring_a[1].clone();
    for (seq, name) in [(2u64, "w2"), (3, "w3")] {
        let mut send_report = report(
            seq,
            boot_facts.clone(),
            Some(seq),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId(name.to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(away.clone()),
                follow: false,
            }),
            name,
        );
        send_report.screens.push(screen("out-b", 800));
        let _ = accepted(&mut engine, &send_report);
    }
    let mut w2 = sfact("w2", "out-a", 100);
    away_hidden(&mut w2);
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w-missing");
    away_hidden(&mut w3);
    let mut batch_report = report(
        4,
        vec![sfact("w1", "out-a", 0), w2, w3, sfact("w4", "out-b", 0)],
        Some(10),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
        }),
        "w1",
    );
    batch_report.screens.push(screen("out-b", 800));
    let (reply, settlements) = accepted_batched(
        &mut engine,
        &batch_report,
        &[crate::world_report::BatchedCommand::new(
            11,
            WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w4".to_owned())),
            },
        )],
    );
    assert_eq!(settlements.len(), 2);
    for settlement in &settlements {
        assert!(
            matches!(
                settlement.disposition,
                crate::world_report::CommandDisposition::Executed(_)
            ),
            "batch command must execute; got {settlement:?}"
        );
    }
    // The earlier selection still switches visibility without retaining
    // a focus effect for w3.
    let w1_shown = row(&reply, "w1")
        .visibility
        .expect("w1 carries a visibility target")
        .shown;
    let w2_shown = row(&reply, "w2")
        .visibility
        .expect("w2 carries a visibility target")
        .shown;
    let w3_row = row(&reply, "w3");
    let w3_shown = w3_row
        .visibility
        .expect("w3 carries a visibility target")
        .shown;
    assert!(
        w2_shown && w3_shown && !w1_shown,
        "seq 10 must switch to away (w1_shown={w1_shown} w2_shown={w2_shown} w3_shown={w3_shown}); views={:?}",
        engine.world.workspace.views
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&w3_row.workspace),
        "logical out-a view is the away workspace"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| {
                binding
                    .effect
                    .as_ref()
                    .is_none_or(|effect| effect.target.0 != "w3")
            }),
        "no retained binding may carry a w3 effect; retained={:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_none_or(|slot| slot.window_id().is_none_or(|target| target.0 != "w3")),
        "no pending focus may name withheld w3; pending={:?}",
        engine.world.focus.pending_focus
    );
    // The newer command owns the published focus and the cursor.
    let effect = reply
        .focus_request
        .as_ref()
        .expect("seq 11 focus on out-b publishes");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w4",
        "newer focus wins the reply"
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("w4".to_owned())),
        "older freeze must not take the newer cursor; cursor={:?} pending={:?}",
        engine.world.focus.logical_focus_cursor,
        engine.world.focus.pending_focus
    );
    assert_eq!(engine.world.command_highwater, Some(11));
}

#[test]
fn scoped_pick_ineligible_intact_chain_keeps_ungated_focus() {
    // Negative control for the command-lane guard: level host,
    // w3 route-ineligible for a non-chain reason (fullscreen known
    // on a non-state-neutral host), owner chain intact (w3 -> w2,
    // both present and unheld). The ungated effect is unchanged.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let (mut engine, _home, away) = boot_and_send_away(caps_level(), facts, &["w2", "w3"]);
    let mut w2 = sfact("w2", "out-a", 100);
    away_hidden(&mut w2);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    away_hidden(&mut f3);
    f3.fullscreen = Some(true);
    let focused = accepted(
        &mut engine,
        &report(
            4,
            vec![sfact("w1", "out-a", 0), w2, f3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
    );
    let away_key = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(away),
    };
    let eligible = engine.tx(|tx| {
        tx.selection_route_eligible(&WindowId("w3".to_owned()), &away_key, &BTreeSet::new())
    });
    assert!(
        !eligible,
        "fullscreen must make w3 ineligible on a non-state-neutral host"
    );
    let effect = focused
        .focus_request
        .as_ref()
        .expect("intact chain keeps the existing ungated effect");
    assert_eq!(
        effect.target,
        crate::world_report::FocusTarget::Window(WindowId("w3".to_owned()))
    );
    assert!(
        effect.after_shown.is_none(),
        "intact control stays ungated: {effect:?}"
    );
}

#[test]
fn scoped_pick_ineligible_broken_chain_command_lane_withholds_and_switches() {
    // Reachability probe for the command-lane guard: same
    // ineligibility as the intact control, but w3's owner is absent,
    // so its chain is broken inside `focus_owned_suppressed` (the
    // home is not held, so that lane is entered). Expected: no focus
    // effect, no pending, and the focusless switch retained (a
    // binding exists for the away output).
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let (mut engine, _home, away) = boot_and_send_away(caps_level(), facts, &["w2", "w3"]);
    let mut w2 = sfact("w2", "out-a", 100);
    away_hidden(&mut w2);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w-missing");
    away_hidden(&mut f3);
    f3.fullscreen = Some(true);
    let focused = accepted(
        &mut engine,
        &report(
            4,
            vec![sfact("w1", "out-a", 0), w2, f3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
    );
    let away_key = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(away),
    };
    let eligible = engine.tx(|tx| {
        tx.selection_route_eligible(&WindowId("w3".to_owned()), &away_key, &BTreeSet::new())
    });
    assert!(
        !eligible,
        "fullscreen must make w3 ineligible on a non-state-neutral host"
    );
    assert!(
        focused.focus_request.is_none(),
        "broken chain in the command lane must publish no focus; got {:?} pending={:?} cursor={:?} bindings={:?}",
        focused.focus_request,
        engine.world.focus.pending_focus,
        engine.world.focus.logical_focus_cursor,
        engine.world.settlement.retained_selection
    );
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "no pending focus may survive; pending={:?} bindings={:?}",
        engine.world.focus.pending_focus,
        engine.world.settlement.retained_selection
    );
    assert!(
        !engine.world.settlement.retained_selection.is_empty(),
        "focusless switch must be retained (command lane entered, not the direct fallthrough); focus_request={:?} cursor={:?}",
        focused.focus_request,
        engine.world.focus.logical_focus_cursor
    );
}

#[test]
fn scoped_pick_held_home_unknown_visible_broken_chain_publishes_no_focus() {
    // Holding w2 fences the away home, so the owned-suppression lane
    // bails and the direct fallthrough guard is the only fence. Unknown
    // visibility makes w3 route-ineligible, and its broken owner chain
    // must still withhold the focus effect.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let (mut engine, _home, away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    f3.visibility.visible = None;
    f3.visibility.suppression_owned = Some(true);
    let mut grant = report(
        4,
        vec![sfact("w1", "out-a", 0), f3],
        Some(4),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
        }),
        "w1",
    );
    grant.held_windows = vec![HeldWindowRow {
        window: WindowId("w2".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    let focused = accepted(&mut engine, &grant);
    let away_key = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(away.clone()),
    };
    let eligible = engine.tx(|tx| {
        tx.selection_route_eligible(
            &WindowId("w3".to_owned()),
            &away_key,
            &BTreeSet::from([away_key.clone()]),
        )
    });
    assert!(
        !eligible,
        "unknown visibility plus held home must make w3 route-ineligible; focus_request={:?}",
        focused.focus_request
    );
    assert!(
        focused.focus_request.is_none(),
        "broken owner chain (held w2) with unknown visibility must not publish an ungated focus effect; got {:?} pending={:?} cursor={:?}",
        focused.focus_request,
        engine.world.focus.pending_focus,
        engine.world.focus.logical_focus_cursor
    );
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "no pending focus may survive the withheld grant; pending={:?}",
        engine.world.focus.pending_focus
    );
    assert_ne!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("w3".to_owned())),
        "withheld w3 must not own the cursor; cursor={:?}",
        engine.world.focus.logical_focus_cursor
    );
}

#[test]
fn scoped_pick_held_home_proven_visible_broken_chain_keeps_focus() {
    // Positive-visibility control for the unknown-visible bypass
    // fix: same held-owner sequence, but w3 is proven visible, so
    // the direct fallthrough focus is unchanged.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let (mut engine, _home, _away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    f3.visibility.visible = Some(true);
    f3.visibility.suppression_owned = Some(true);
    let mut grant = report(
        4,
        vec![sfact("w1", "out-a", 0), f3],
        Some(4),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
        }),
        "w1",
    );
    grant.held_windows = vec![HeldWindowRow {
        window: WindowId("w2".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    let focused = accepted(&mut engine, &grant);
    let effect = focused
        .focus_request
        .as_ref()
        .expect("proven-visible target keeps the direct fallthrough focus");
    assert_eq!(
        effect.target,
        crate::world_report::FocusTarget::Window(WindowId("w3".to_owned()))
    );
    assert!(
        effect.after_shown.is_none(),
        "positive-visibility control stays ungated: {effect:?}"
    );
}

#[test]
fn legacy_pick_ineligible_broken_chain_keeps_ungated_focus() {
    // Legacy negative control: same held-owner sequence as Item 2
    // but on a non-level host (no level-triggered visibility). The
    // guards are level-only, so the ungated effect is unchanged.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let (mut engine, _home, _away) = boot_and_send_away(caps_neutral(), facts, &["w2", "w3"]);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    away_hidden(&mut f3);
    let mut grant = report(
        4,
        vec![sfact("w1", "out-a", 0), f3],
        Some(4),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
        }),
        "w1",
    );
    grant.held_windows = vec![HeldWindowRow {
        window: WindowId("w2".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    let focused = accepted(&mut engine, &grant);
    let effect = focused
        .focus_request
        .as_ref()
        .expect("legacy host keeps the existing ungated effect");
    assert_eq!(
        effect.target,
        crate::world_report::FocusTarget::Window(WindowId("w3".to_owned()))
    );
    assert!(
        effect.after_shown.is_none(),
        "legacy control stays ungated: {effect:?}"
    );
}

#[test]
fn legacy_pick_correlated_feedback_held_member_withholds_as_before() {
    // Non-level host: legacy arrival proof for a held frozen member
    // withholds via staged homing (pre-existing behaviour). The
    // scoped-only feedback block must not change this outcome.
    let facts = vec![
        sfact("w1", "out-a", 0),
        sfact("w2", "out-a", 100),
        sfact("w3", "out-a", 200),
    ];
    let (mut engine, _home, _away) = boot_and_send_away(caps_neutral(), facts, &["w2", "w3"]);
    let mut w2 = sfact("w2", "out-a", 100);
    away_hidden(&mut w2);
    let mut w3 = sfact("w3", "out-a", 200);
    away_hidden(&mut w3);
    let focused = accepted(
        &mut engine,
        &report(
            4,
            vec![sfact("w1", "out-a", 0), w2, w3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
    );
    let effect = focused.focus_request.clone().expect("legacy grant");
    let rev = focused.state_revision;
    let frame2 = row(&focused, "w2")
        .effective_frame
        .unwrap_or_else(|| rect(100, 0, 40, 90));
    let frame3 = row(&focused, "w3")
        .effective_frame
        .unwrap_or_else(|| rect(200, 0, 40, 90));
    let mut w1 = sfact("w1", "out-a", 0);
    away_hidden(&mut w1);
    let mut proving = report(5, vec![w1, sfact("w2", "out-a", 100)], None, None, "");
    proving.held_windows = vec![HeldWindowRow {
        window: WindowId("w3".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    proving.visibility_attempts = vec![
        vis_confirmed("w1", false, rev, 5),
        vis_confirmed("w2", true, rev, 5),
        vis_confirmed("w3", true, rev, 5),
    ];
    let mut feedback = proven_feedback(&effect.id, "w2", effect.issued_revision, 5, Some(frame2));
    feedback.arrival.push(shown_bracket("w3", 5, Some(frame3)));
    proving.focus_feedback = vec![feedback];
    let settled = accepted(&mut engine, &proving);
    assert_eq!(settled.switch_settled.len(), 1, "terminal: {settled:?}");
    assert_eq!(
        settled.switch_settled[0].focus,
        crate::world_report::SwitchFocus::Unproven,
        "legacy correlated feedback outcome is unchanged by scoped proof blocking"
    );
}

#[test]
fn scoped_pick_minimized_family_member_preserves_focus_grant_and_proof() {
    // A known non-target family member minimized at grant cannot be
    // waited for by the freeze loop, so it is filtered from the
    // frozen members; the target's focus grant and proof are
    // preserved, and the member's switch obligation still settles
    // (as a failed verdict) rather than disappearing.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let mut w4 = sfact("w4", "out-a", 300);
    transient(&mut w4, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3, w4];
    let (mut engine, _home, _away) = boot_and_send_away(caps_both(), facts, &["w2", "w3", "w4"]);
    let mut f2 = sfact("w2", "out-a", 100);
    away_hidden(&mut f2);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    away_hidden(&mut f3);
    let mut f4 = sfact("w4", "out-a", 300);
    transient(&mut f4, "w2");
    away_hidden(&mut f4);
    f4.minimized = Some(true);
    let focused = accepted(
        &mut engine,
        &report(
            5,
            vec![sfact("w1", "out-a", 0), f2, f3, f4],
            Some(5),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
    );
    let effect = focused
        .focus_request
        .clone()
        .expect("minimized sibling must not withhold the target grant");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w3"
    );
    assert_eq!(
        member_names(&focused),
        vec!["w2".to_owned(), "w3".to_owned()],
        "minimized sibling w4 is filtered from frozen members by the freeze loop"
    );
    let binding = retained_binding(&engine);
    assert!(
        binding.scoped_pick && binding.effect.is_some(),
        "binding: {binding:?}"
    );
    assert!(
        binding.switch_members.iter().any(|m| m.window.0 == "w4"),
        "switch obligations unchanged: minimized sibling still settles: {:?}",
        binding.switch_members
    );
    // Frozen relatives prove focus; the minimized sibling's failed
    // correlated verdict settles the switch CompletedWithFailures.
    let rev = focused.state_revision;
    let frame_of = |w: &str, x: i32| {
        row(&focused, w)
            .effective_frame
            .unwrap_or_else(|| rect(x, 0, 40, 90))
    };
    let mut failed_w4 = vis_confirmed("w4", true, rev, 6);
    failed_w4.post.as_mut().unwrap().visibility.visible = Some(false);
    let mut proving = report(
        6,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w2", "out-a", 100),
            sfact("w3", "out-a", 200),
            sfact("w4", "out-a", 300),
        ],
        None,
        None,
        "",
    );
    proving.visibility_attempts = vec![
        vis_confirmed("w1", false, rev, 6),
        vis_confirmed("w2", true, rev, 6),
        vis_confirmed("w3", true, rev, 6),
        failed_w4,
    ];
    let mut feedback = proven_feedback(
        &effect.id,
        "w3",
        effect.issued_revision,
        6,
        Some(frame_of("w3", 200)),
    );
    feedback
        .arrival
        .push(shown_bracket("w2", 6, Some(frame_of("w2", 100))));
    proving.focus_feedback = vec![feedback];
    let settled = accepted(&mut engine, &proving);
    assert_eq!(settled.switch_settled.len(), 1, "terminal: {settled:?}");
    assert_eq!(
        settled.switch_settled[0].outcome,
        crate::world_report::SwitchOutcome::CompletedWithFailures,
        "event: {settled:?}"
    );
    assert_eq!(
        settled.switch_settled[0].focus,
        crate::world_report::SwitchFocus::Proven,
        "target proof preserved despite minimized sibling: {settled:?}"
    );
    assert_eq!(
        settled.switch_settled[0].failed,
        vec![WindowId("w4".to_owned())],
        "minimized sibling reported failed, not dropped: {settled:?}"
    );
}

#[test]
fn scoped_pick_minimized_parent_preserves_child_focus_grant() {
    // Target is the modal child w3; its parent w2 is minimized at
    // grant. The parent cannot freeze, so the freeze loop filters
    // it; the child's grant is preserved over {w3} alone.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let (mut engine, _home, _away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut f2 = sfact("w2", "out-a", 100);
    away_hidden(&mut f2);
    f2.minimized = Some(true);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    away_hidden(&mut f3);
    let focused = accepted(
        &mut engine,
        &report(
            4,
            vec![sfact("w1", "out-a", 0), f2, f3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
    );
    let effect = focused
        .focus_request
        .clone()
        .expect("minimized parent must not withhold the child grant");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w3"
    );
    assert_eq!(
        member_names(&focused),
        vec!["w3".to_owned()],
        "minimized parent filtered by the freeze loop: {:?}",
        focused.focus_request
    );
    let binding = retained_binding(&engine);
    assert!(
        binding.scoped_pick && binding.effect.is_some(),
        "binding: {binding:?}"
    );
    assert!(
        binding.switch_members.iter().any(|m| m.window.0 == "w2"),
        "parent switch obligation unchanged: {:?}",
        binding.switch_members
    );
}

// Elsewhere-output, elsewhere-workspace (same output) and
// sticky-on-another-output relatives cannot be constructed through
// these fixtures without hand-seeding staged homing: `report`
// carries one screen and ingest homes transients from their root.
// Those states are left to the freeze loop's existing row filters
// (row output / shown / authority), not hand-seeded here.
#[test]
fn scoped_pick_relative_states_follow_freeze_loop_filters() {
    // Shared fixture: target w3, parent w2, sibling child w4. Only
    // w4's grant fact varies. Relatives the freeze loop can wait
    // for (controlled shown row, not minimized) freeze and block
    // proof as members; relatives it cannot wait for are filtered
    // without withholding the target grant.
    type RelativeCase = (&'static str, fn(&mut WindowFact), Vec<&'static str>);
    let cases: [RelativeCase; 2] = [
        (
            "fullscreen sibling freezes",
            |f: &mut WindowFact| f.fullscreen = Some(true),
            vec!["w2", "w3", "w4"],
        ),
        (
            "uncontrolled sibling (unreadable visibility) filtered",
            |f: &mut WindowFact| {
                f.visibility.visible = None;
                f.visibility.suppression_owned = None;
            },
            vec!["w2", "w3"],
        ),
    ];
    for (label, mutate, expected) in cases {
        let mut w3 = sfact("w3", "out-a", 200);
        transient(&mut w3, "w2");
        let mut w4 = sfact("w4", "out-a", 300);
        transient(&mut w4, "w2");
        let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3, w4];
        let (mut engine, _home, _away) =
            boot_and_send_away(caps_both(), facts, &["w2", "w3", "w4"]);
        let mut f2 = sfact("w2", "out-a", 100);
        away_hidden(&mut f2);
        let mut f3 = sfact("w3", "out-a", 200);
        transient(&mut f3, "w2");
        away_hidden(&mut f3);
        let mut f4 = sfact("w4", "out-a", 300);
        transient(&mut f4, "w2");
        away_hidden(&mut f4);
        mutate(&mut f4);
        let focused = accepted(
            &mut engine,
            &report(
                5,
                vec![sfact("w1", "out-a", 0), f2, f3, f4],
                Some(5),
                Some(WorldCommand::Focus {
                    window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
                }),
                "w1",
            ),
        );
        assert!(
            focused.focus_request.is_some(),
            "{label}: target grant preserved: {:?}",
            focused.focus_request
        );
        let expected: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        assert_eq!(member_names(&focused), expected, "{label}");
        let binding = retained_binding(&engine);
        assert!(
            binding.switch_members.iter().any(|m| m.window.0 == "w4"),
            "{label}: switch obligations unchanged: {:?}",
            binding.switch_members
        );
    }
}

#[test]
fn scoped_pick_missing_link_target_roots_at_self() {
    // Canonical missing link: the target parents a modal child and
    // has no owner link of its own. It is its own root, not broken,
    // so scoping applies over {root target, modal child}.
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let facts = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let (mut engine, _home, _away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut f2 = sfact("w2", "out-a", 100);
    away_hidden(&mut f2);
    let mut f3 = sfact("w3", "out-a", 200);
    transient(&mut f3, "w2");
    away_hidden(&mut f3);
    let focused = accepted(
        &mut engine,
        &report(
            4,
            vec![sfact("w1", "out-a", 0), f2, f3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
    );
    assert_eq!(
        member_names(&focused),
        vec!["w2".to_owned(), "w3".to_owned()],
        "missing-link root still scopes over its modal child: {:?}",
        focused.focus_request
    );
    assert!(retained_binding(&engine).scoped_pick);
}

#[test]
fn scoped_pick_held_screen_withholds_observed_proof() {
    // A held screen at the destination output blocks scoped
    // observed proof even when every member fact looks clean:
    // domain/output holds are not the unrelated-held-sibling case.
    let (mut engine, focused) = sibling_grant();
    let frame2 = row(&focused, "w2").effective_frame;
    let frame3 = row(&focused, "w3").effective_frame;
    let mut w1 = sfact("w1", "out-a", 0);
    away_hidden(&mut w1);
    let mut w2 = sfact("w2", "out-a", 100);
    w2.rect = frame2;
    let mut w3 = sfact("w3", "out-a", 200);
    w3.rect = frame3;
    let mut proving = report(5, vec![w1, w2, w3], None, None, "w2");
    proving.screens.clear();
    proving.held_screens = vec![crate::world_report::HeldScreenRow {
        output: OutputId("out-a".to_owned()),
        ordinal: 0,
        diagnostic: crate::world_report::RowDiagnostic {
            scope: crate::world_report::AuthorityScope::Output(OutputId("out-a".to_owned())),
            row: crate::world_report::RowDiagnosticLane::Screen,
            id: Some("out-a".to_owned()),
            kind: RowDiagnosticKind::Unreadable,
        },
    }];
    let reply = accepted(&mut engine, &proving);
    assert!(
        reply.switch_settled.is_empty(),
        "held destination screen must withhold scoped observed proof: {reply:?}"
    );
    let binding = retained_binding(&engine);
    assert!(
        binding.scoped_pick,
        "binding survives, unproven: {binding:?}"
    );
}

#[test]
fn scoped_pick_unrelated_held_sibling_does_not_block_target_proof() {
    let (mut engine, focused) = sibling_grant();
    let effect = focused.focus_request.clone().expect("grant");
    let rev = focused.state_revision;
    let grant_frame = row(&focused, "w2").effective_frame;
    let mut w1 = sfact("w1", "out-a", 0);
    away_hidden(&mut w1);
    let mut proving = report(5, vec![w1, sfact("w2", "out-a", 100)], None, None, "");
    proving.held_windows = vec![HeldWindowRow {
        window: WindowId("w3".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    proving.visibility_attempts = vec![
        vis_confirmed("w1", false, rev, 5),
        vis_confirmed("w2", true, rev, 5),
    ];
    proving.focus_feedback = vec![proven_feedback(
        &effect.id,
        "w2",
        effect.issued_revision,
        5,
        grant_frame,
    )];
    let arrived = accepted(&mut engine, &proving);
    assert!(
        arrived.switch_settled.is_empty(),
        "full switch still waits for the held sibling: {arrived:?}"
    );
    let binding = retained_binding(&engine);
    assert!(
        binding.arrival_ready,
        "held unrelated sibling w3 must not block target focus proof"
    );
}

#[test]
fn scoped_pick_held_destination_withholds_focus_proof() {
    let (mut engine, focused) = sibling_grant();
    let effect = focused.focus_request.clone().expect("grant");
    let rev = focused.state_revision;
    let grant_frame = row(&focused, "w2").effective_frame;
    let mut w1 = sfact("w1", "out-a", 0);
    away_hidden(&mut w1);
    let mut w3 = sfact("w3", "out-a", 200);
    away_hidden(&mut w3);
    let mut proving = report(5, vec![w1, w3], None, None, "");
    proving.held_windows = vec![HeldWindowRow {
        window: WindowId("w2".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    proving.visibility_attempts = vec![
        vis_confirmed("w1", false, rev, 5),
        vis_confirmed("w2", true, rev, 5),
        vis_confirmed("w3", true, rev, 5),
    ];
    proving.focus_feedback = vec![proven_feedback(
        &effect.id,
        "w2",
        effect.issued_revision,
        5,
        grant_frame,
    )];
    let reply = accepted(&mut engine, &proving);
    assert_eq!(reply.switch_settled.len(), 1, "terminal: {reply:?}");
    assert_ne!(
        reply.switch_settled[0].focus,
        crate::world_report::SwitchFocus::Proven,
        "genuinely held destination must not prove focus"
    );
    assert_eq!(
        reply.switch_settled[0].outcome,
        crate::world_report::SwitchOutcome::CompletedWithFailures
    );
}

#[test]
fn scoped_pick_failed_target_verdict_withholds_focus_proof() {
    let (mut engine, focused) = sibling_grant();
    let rev = focused.state_revision;
    let mut failed_w2 = vis_confirmed("w2", true, 5, 5);
    failed_w2.revision = rev;
    failed_w2.post.as_mut().unwrap().visibility.visible = Some(false);
    let mut proving = report(
        5,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w2", "out-a", 100),
            sfact("w3", "out-a", 200),
        ],
        None,
        None,
        "w2",
    );
    proving.visibility_attempts = vec![
        vis_confirmed("w1", false, rev, 5),
        failed_w2,
        vis_confirmed("w3", true, rev, 5),
    ];
    let reply = accepted(&mut engine, &proving);
    assert!(
        reply.switch_settled.is_empty(),
        "failed target must withhold the terminal: {reply:?}"
    );
    let binding = retained_binding(&engine);
    assert_eq!(
        binding
            .switch_evidence
            .get(&WindowId("w2".to_owned()))
            .copied(),
        Some(crate::world_selection::SwitchMemberVerdict::Failed)
    );
}

#[test]
fn scoped_pick_newer_pick_wins_over_older_pick() {
    // A rapid second pick to the same destination is dispatched
    // direct (the first pick's view flight already targets it): the
    // newer target gets the focus request, and the older scoped
    // binding must never prove focus for its superseded target.
    let (mut engine, first) = sibling_grant();
    assert_eq!(
        first
            .focus_request
            .as_ref()
            .unwrap()
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w2"
    );
    let first_binding = retained_binding(&engine);
    let mut w2 = sfact("w2", "out-a", 100);
    away_hidden(&mut w2);
    let mut w3 = sfact("w3", "out-a", 200);
    away_hidden(&mut w3);
    let second = accepted(
        &mut engine,
        &report(
            5,
            vec![sfact("w1", "out-a", 0), w2, w3],
            Some(5),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
    );
    let effect = second.focus_request.clone().expect("newer pick granted");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w3"
    );
    let rev = first.state_revision;
    let attempts: Vec<_> = first_binding
        .switch_members
        .iter()
        .map(|m| vis_confirmed(&m.window.0, m.shown, rev, 6))
        .collect();
    let mut proving = report(
        6,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w2", "out-a", 100),
            sfact("w3", "out-a", 200),
        ],
        None,
        None,
        "w3",
    );
    proving.visibility_attempts = attempts;
    let reply = accepted(&mut engine, &proving);
    assert!(
        reply.switch_settled.is_empty(),
        "superseded first pick must never settle proven: {reply:?}"
    );
    let binding = retained_binding(&engine);
    assert_eq!(
        binding.effect.as_ref().unwrap().target.0,
        "w2",
        "older binding holds unproven, never upgraded to the newer pick"
    );
    assert!(!binding.arrival_ready);
}

#[test]
fn non_level_host_pick_keeps_legacy_whole_shown_set() {
    // Without level-triggered visibility, the same pick still freezes
    // every controlled shown sibling.
    let facts = vec![
        sfact("w1", "out-a", 0),
        sfact("w2", "out-a", 100),
        sfact("w3", "out-a", 200),
    ];
    let (mut engine, _home, _away) = boot_and_send_away(caps_neutral(), facts, &["w2", "w3"]);
    let mut w2 = sfact("w2", "out-a", 100);
    away_hidden(&mut w2);
    let mut w3 = sfact("w3", "out-a", 200);
    away_hidden(&mut w3);
    let focused = accepted(
        &mut engine,
        &report(
            4,
            vec![sfact("w1", "out-a", 0), w2, w3],
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
        ),
    );
    assert_eq!(
        member_names(&focused),
        vec!["w2".to_owned(), "w3".to_owned()],
        "legacy hosts keep the whole shown set"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .values()
        .next()
        .expect("retained binding");
    assert!(!binding.scoped_pick);
}

#[test]
fn whole_workspace_migration_is_not_a_scoped_pick() {
    let facts = vec![
        sfact("w1", "out-a", 0),
        sfact("w2", "out-a", 100),
        sfact("w3", "out-a", 200),
    ];
    let (mut engine, _home, away) = boot_and_send_away(caps_both(), facts, &["w2", "w3"]);
    let mut settle = report(
        4,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w2", "out-a", 100),
            sfact("w3", "out-a", 200),
        ],
        None,
        None,
        "",
    );
    settle.member_attempts = vec![
        proving_attempt("op-2", "w2", &_home, &away),
        proving_attempt("op-3", "w3", &_home, &away),
    ];
    let _ = accepted(&mut engine, &settle);
    let mut w2 = sfact("w2", "out-a", 100);
    w2.visibility.visible = Some(true);
    let mut migrated_report = report(
        5,
        vec![sfact("w1", "out-a", 0), w2, sfact("w3", "out-a", 200)],
        Some(5),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(away.clone()),
        }),
        "w2",
    );
    migrated_report.screens.push(screen("out-b", 800));
    let (migrated_outcome, _) = engine.handle_report(&migrated_report, &[]);
    let migrated = match migrated_outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("migration rejected: {other:?}"),
    };
    let _ = &migrated;
    let _ = migrated;
    let binding = engine
        .world
        .settlement
        .retained_selection
        .values()
        .next()
        .expect("migration binding");
    assert!(!binding.scoped_pick, "migration never scopes");
    let mut names: Vec<String> = binding
        .members
        .iter()
        .map(|member| member.window.0.clone())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["w2".to_owned(), "w3".to_owned()],
        "whole-workspace migration freezes its full shown set"
    );
}

#[test]
fn sticky_null_on_proved_static_secondary_admits_only_for_native_sticky_non_host_owned() {
    let run = |caps: HostCapabilities, primary: Option<&str>| {
        // Per-output-local mode: two independent output rings, matching
        // the primary-only authority harness this admission belongs to.
        let mut engine = WorldEngine::new_test_bound_with_initial_settings(
            "gen-1",
            "adapter-1",
            caps,
            vec![(
                "mode".to_owned(),
                crate::connection::RawSettingValue::String("per-output-local".to_owned()),
            )],
        )
        .expect("generation");
        let mut w1 = sfact("w1", "out-a", 0);
        w1.sticky = Some(false);
        let w2 = sfact("w2", "out-b", 800);
        let mut report = report(1, vec![w1, w2], None, None, "");
        report.screens.push(screen("out-b", 800));
        report.primary_output = primary.map(|p| OutputId(p.to_owned()));
        let _reply = accepted(&mut engine, &report);
        engine
    };
    let has_member = |engine: &WorldEngine, window: &str| {
        engine
            .logical_members_all()
            .iter()
            .any(|member| member.0 == window)
    };
    let derived_hold = |engine: &WorldEngine, window: &str| {
        engine
            .world
            .staged
            .derived
            .get(&WindowId(window.to_owned()))
            .expect("classified window")
            .hold
    };
    // Non-host-owned with native sticky: the secondary's sticky null is
    // unobservable-but-safe under the proved primary, so w2 homes.
    let admitted = run(
        HostCapabilities {
            host_owned: false,
            native_sticky: true,
            window_suppression: true,
            maximize: true,
            fullscreen: true,
            ..Default::default()
        },
        Some("out-a"),
    );
    assert!(!derived_hold(&admitted, "w1"), "primary window is not held");
    assert!(
        has_member(&admitted, "w2"),
        "proved static secondary admits the sticky-null window"
    );
    assert!(
        !derived_hold(&admitted, "w2"),
        "admitted secondary is not held"
    );
    // With native sticky but no proved primary (two screens, no
    // designation), the same null stays fail-closed.
    let held = run(
        HostCapabilities {
            host_owned: false,
            native_sticky: true,
            window_suppression: true,
            maximize: true,
            fullscreen: true,
            ..Default::default()
        },
        None,
    );
    assert!(
        derived_hold(&held, "w2"),
        "sticky null without a proved primary must hold"
    );
}

/// Settle a send with the adapter's proving attempt, then two plain
/// repeats. Returns the last two replies so callers can pin stable
/// visibility revisions (no repeated writes) across further reports.
fn proven_settle(
    engine: &mut WorldEngine,
    seq: u64,
    facts: Vec<WindowFact>,
    focused: &str,
    attempts: Vec<MemberAttempt>,
    second_screen: bool,
) -> (
    crate::world_report::WorldReplyV4,
    crate::world_report::WorldReplyV4,
) {
    let mut attempt_report = report(seq, facts.clone(), None, None, focused);
    attempt_report.member_attempts = attempts;
    if second_screen {
        attempt_report.screens.push(screen("out-b", 800));
    }
    let _ = accepted(engine, &attempt_report);
    let mut first_repeat = report(seq + 1, facts.clone(), None, None, focused);
    if second_screen {
        first_repeat.screens.push(screen("out-b", 800));
    }
    let first = accepted(engine, &first_repeat);
    let mut second_repeat = report(seq + 2, facts, None, None, focused);
    if second_screen {
        second_repeat.screens.push(screen("out-b", 800));
    }
    let second = accepted(engine, &second_repeat);
    (first, second)
}

fn assert_settled(engine: &WorldEngine, label: &str) {
    assert!(
        engine.world.settlement.retained.is_empty(),
        "{label}: no retained transfer after settling, got {:?}",
        engine.world.settlement.retained
    );
}

fn revs_stable(
    first: &crate::world_report::WorldReplyV4,
    second: &crate::world_report::WorldReplyV4,
    windows: &[&str],
) {
    for window in windows {
        assert_eq!(
            row(second, window).visibility.map(|target| target.revision),
            row(first, window).visibility.map(|target| target.revision),
            "{window} keeps a stable visibility revision (no write loop)"
        );
    }
}

fn modal_facts() -> Vec<WindowFact> {
    let mut w2 = sfact("w2", "out-a", 100);
    transient(&mut w2, "w1");
    vec![sfact("w1", "out-a", 0), w2]
}

#[test]
fn nonmodal_dialog_send_to_workspace_moves_only_the_dialog() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let mut w2 = sfact("w2", "out-a", 100);
    nonmodal_dialog(&mut w2, "w1");
    let facts = vec![sfact("w1", "out-a", 0), w2];
    let introduced = accepted(&mut engine, &report(2, facts.clone(), None, None, ""));
    assert_eq!(
        row(&introduced, "w2").workspace,
        home,
        "non-modal dialog starts on its own current-view home"
    );
    // Focused dialog send: the dialog alone moves (pre-change it was
    // homed from its owner and pulled back; a focused send executed).
    let sent = send(&mut engine, 3, "w2", &away, facts.clone());
    assert_eq!(row(&sent, "w2").workspace, away, "dialog sent away");
    assert_eq!(row(&sent, "w1").workspace, home, "app stays home");
    let (first, second) = proven_settle(
        &mut engine,
        4,
        facts,
        "",
        vec![proving_attempt("op-3", "w2", &home, &away)],
        false,
    );
    assert_eq!(row(&second, "w2").workspace, away, "dialog stays away");
    assert_eq!(row(&second, "w1").workspace, home, "app never moved");
    revs_stable(&first, &second, &["w1", "w2"]);
    assert_settled(&engine, "non-modal workspace send");
}

#[test]
fn nonmodal_dialog_send_to_another_output_moves_only_the_dialog() {
    let mut engine = engine_with_caps(caps_level());
    let mut boot_report = report(
        1,
        vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
        None,
        None,
        "",
    );
    boot_report.screens.push(screen("out-b", 800));
    let boot = accepted(&mut engine, &boot_report);
    let ring_b = ring_ids(&boot, "out-b");
    let away_b = ring_b[0].clone();
    let mut w2 = sfact("w2", "out-a", 100);
    nonmodal_dialog(&mut w2, "w1");
    let mut intro = report(
        2,
        vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800), w2],
        None,
        None,
        "",
    );
    intro.screens.push(screen("out-b", 800));
    let _ = accepted(&mut engine, &intro);
    let mut w2_b = sfact("w2", "out-b", 900);
    nonmodal_dialog(&mut w2_b, "w1");
    let arrival = vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800), w2_b];
    let mut send_report = report(
        3,
        arrival.clone(),
        Some(3),
        Some(WorldCommand::SendDirectional {
            window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            direction: crate::directional::Direction::Right,
            follow: false,
        }),
        "w2",
    );
    send_report.screens.push(screen("out-b", 800));
    let sent = accepted(&mut engine, &send_report);
    assert_eq!(row(&sent, "w2").output.0, "out-b", "dialog crossed");
    assert_eq!(row(&sent, "w2").workspace, away_b);
    assert_eq!(row(&sent, "w1").output.0, "out-a", "app stays behind");
    let attempt = MemberAttempt {
        operation_id: "op-3".to_owned(),
        window: WindowId("w2".to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: away_b.clone(),
        disposition: FrameSetter::Accepted.into(),
        pre: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(ring_ids(&sent, "out-a")[0].clone()),
        }),
        post: Some(WorkspaceRef::Logical {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(away_b.clone()),
        }),
        attempt_ms: 7,
    };
    let (first, second) = proven_settle(&mut engine, 4, arrival, "", vec![attempt], true);
    assert_eq!(row(&second, "w2").output.0, "out-b");
    assert_eq!(row(&second, "w1").output.0, "out-a", "app never crossed");
    assert_eq!(
        row(&second, "w3").output.0,
        "out-b",
        "destination tenant stays"
    );
    revs_stable(&first, &second, &["w1", "w2", "w3"]);
    assert_settled(&engine, "non-modal cross-output send");
}

#[test]
fn app_send_leaves_its_nonmodal_dialog_behind() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let mut w2 = sfact("w2", "out-a", 100);
    nonmodal_dialog(&mut w2, "w1");
    let facts = vec![sfact("w1", "out-a", 0), w2];
    let _ = accepted(&mut engine, &report(2, facts.clone(), None, None, ""));
    let _sent = send(&mut engine, 3, "w1", &away, facts.clone());
    let (first, second) = proven_settle(
        &mut engine,
        4,
        facts,
        "",
        vec![proving_attempt("op-3", "w1", &home, &away)],
        false,
    );
    assert_eq!(row(&second, "w1").workspace, away, "app moved");
    assert_eq!(
        row(&second, "w2").workspace,
        home,
        "non-modal dialog keeps its own home behind the app"
    );
    assert!(
        row(&second, "w2")
            .visibility
            .is_some_and(|target| target.shown),
        "dialog stays shown on its own current home"
    );
    revs_stable(&first, &second, &["w1", "w2"]);
    assert_settled(&engine, "app send with non-modal dialog");
}

#[test]
fn modal_dialog_relative_send_moves_root_and_dialog() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let facts = modal_facts();
    let _ = accepted(&mut engine, &report(2, facts.clone(), None, None, ""));
    // SendRelative on the focused modal dialog swaps to its root.
    let sent = accepted(
        &mut engine,
        &report(
            3,
            facts.clone(),
            Some(3),
            Some(WorldCommand::SendRelative {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
                source: crate::world_report::SendSource::Explicit(OutputId("out-a".to_owned())),
                delta: 1,
                follow: false,
            }),
            "w2",
        ),
    );
    assert_eq!(row(&sent, "w1").workspace, away, "root sent away");
    // The dialog's derived home lands on the next report's homing pass.
    let (first, second) = proven_settle(
        &mut engine,
        4,
        facts,
        "",
        vec![proving_attempt("op-3", "w1", &home, &away)],
        false,
    );
    for window in ["w1", "w2"] {
        assert_eq!(
            row(&second, window).workspace,
            away,
            "{window} moved together"
        );
        assert!(
            !row(&second, window)
                .visibility
                .expect("level hide on away home")
                .shown
        );
    }
    assert!(
        row(&second, "w1").allocation.is_some(),
        "tiled root joins the destination layout as a leaf"
    );
    revs_stable(&first, &second, &["w1", "w2"]);
    assert_settled(&engine, "modal relative send");
}

#[test]
fn modal_dialog_send_with_follow_moves_root_and_dialog() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let facts = modal_facts();
    let _ = accepted(&mut engine, &report(2, facts.clone(), None, None, ""));
    let sent = accepted(
        &mut engine,
        &report(
            3,
            facts.clone(),
            Some(3),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(away.clone()),
                follow: true,
            }),
            "w2",
        ),
    );
    assert_eq!(
        row(&sent, "w1").workspace,
        away,
        "root sent away with follow"
    );
    // Follow keeps focus on the dialog the user was in, even though
    // the transfer subject was the root (decisions review section 2).
    let effect = sent
        .focus_request
        .as_ref()
        .expect("follow grants a focus effect");
    assert_eq!(
        effect
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w2",
        "follow focus stays on the commanded dialog"
    );
    let (first, second) = proven_settle(
        &mut engine,
        4,
        facts,
        "",
        vec![proving_attempt("op-3", "w1", &home, &away)],
        false,
    );
    for window in ["w1", "w2"] {
        assert_eq!(
            row(&second, window).workspace,
            away,
            "{window} settled away"
        );
        assert!(
            row(&second, window)
                .visibility
                .expect("shown on followed view")
                .shown,
            "{window} shown on the followed destination"
        );
    }
    revs_stable(&first, &second, &["w1", "w2"]);
    assert_settled(&engine, "modal follow send");
}

#[test]
fn modal_dialog_send_with_follow_never_focuses_minimized_dialog() {
    // The commanded dialog is minimised: the root still moves, but
    // no focus request may name the minimised dialog (and follow
    // does not fall back to naming the blocked root either).
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let facts = modal_facts();
    let _ = accepted(&mut engine, &report(2, facts.clone(), None, None, ""));
    let mut minimized_dialog = facts[1].clone();
    minimized_dialog.minimized = Some(true);
    minimized_dialog.visibility.visible = Some(false);
    let minimized_facts = vec![facts[0].clone(), minimized_dialog];
    let sent = accepted(
        &mut engine,
        &report(
            3,
            minimized_facts.clone(),
            Some(3),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(away.clone()),
                follow: true,
            }),
            "w1",
        ),
    );
    assert_eq!(row(&sent, "w1").workspace, away, "root still sent away");
    assert!(
        sent.focus_request.is_none(),
        "follow grants no focus naming the minimised dialog: {:?}",
        sent.focus_request
    );
    let (_first, second) = proven_settle(
        &mut engine,
        4,
        minimized_facts,
        "",
        vec![proving_attempt("op-3", "w1", &home, &away)],
        false,
    );
    assert_eq!(row(&second, "w1").workspace, away, "root settled away");
    assert_settled(&engine, "minimized modal follow send");
}

#[test]
fn modal_dialog_send_to_another_output_moves_root_and_dialog() {
    let mut engine = engine_with_caps(caps_level());
    let mut boot_report = report(
        1,
        vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
        None,
        None,
        "",
    );
    boot_report.screens.push(screen("out-b", 800));
    let boot = accepted(&mut engine, &boot_report);
    let ring_a = ring_ids(&boot, "out-a");
    let home_a = ring_a[0].clone();
    let away_b = ring_ids(&boot, "out-b")[0].clone();
    let mut w2 = sfact("w2", "out-a", 100);
    transient(&mut w2, "w1");
    let mut intro = report(
        2,
        vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800), w2],
        None,
        None,
        "",
    );
    intro.screens.push(screen("out-b", 800));
    let _ = accepted(&mut engine, &intro);
    let mut send_report = report(
        3,
        vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800), {
            let mut d = sfact("w2", "out-a", 100);
            transient(&mut d, "w1");
            d
        }],
        Some(3),
        Some(WorldCommand::SendDirectional {
            window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            direction: crate::directional::Direction::Right,
            follow: false,
        }),
        "w2",
    );
    send_report.screens.push(screen("out-b", 800));
    let sent = accepted(&mut engine, &send_report);
    assert_eq!(
        row(&sent, "w1").output.0,
        "out-b",
        "root crossed with dialog"
    );
    assert_eq!(row(&sent, "w1").workspace, away_b);
    let mut w2_b = sfact("w2", "out-b", 900);
    transient(&mut w2_b, "w1");
    let arrival = vec![sfact("w1", "out-b", 800), sfact("w3", "out-b", 1000), w2_b];
    let attempt = MemberAttempt {
        operation_id: "op-3".to_owned(),
        window: WindowId("w1".to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: away_b.clone(),
        disposition: FrameSetter::Accepted.into(),
        pre: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(home_a),
        }),
        post: Some(WorkspaceRef::Logical {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(away_b.clone()),
        }),
        attempt_ms: 7,
    };
    let (first, second) = proven_settle(&mut engine, 4, arrival, "", vec![attempt], true);
    for window in ["w1", "w2", "w3"] {
        assert_eq!(
            row(&second, window).workspace,
            away_b,
            "{window} at destination"
        );
    }
    let root_alloc = row(&second, "w1")
        .allocation
        .expect("root tiled at destination");
    let tenant_alloc = row(&second, "w3")
        .allocation
        .expect("destination tenant stays tiled");
    assert_ne!(
        root_alloc, tenant_alloc,
        "tiled root joins the destination layout beside its tenant"
    );
    assert!(
        row(&second, "w2")
            .visibility
            .expect("dialog shown at destination home")
            .shown
    );
    revs_stable(&first, &second, &["w1", "w2", "w3"]);
    assert_settled(&engine, "modal cross-output send");
}

#[test]
fn modal_on_modal_on_app_numbered_send_moves_all_three() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let chain = |w2_out: &str, w3_out: &str| {
        let mut w2 = sfact("w2", w2_out, 100);
        transient(&mut w2, "w1");
        let mut w3 = sfact("w3", w3_out, 200);
        transient(&mut w3, "w2");
        vec![sfact("w1", "out-a", 0), w2, w3]
    };
    let facts = chain("out-a", "out-a");
    let introduced = accepted(&mut engine, &report(2, facts.clone(), None, None, ""));
    for window in ["w2", "w3"] {
        assert_eq!(
            row(&introduced, window).workspace,
            home,
            "{window} homed at root"
        );
    }
    // Numbered send from the deepest dialog swaps to the app root.
    let sent = accepted(
        &mut engine,
        &report(
            3,
            facts.clone(),
            Some(3),
            Some(WorldCommand::SendNumbered {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
                source: crate::world_report::SendSource::Explicit(OutputId("out-a".to_owned())),
                index: 2,
                follow: false,
            }),
            "w3",
        ),
    );
    assert_eq!(row(&sent, "w1").workspace, away, "root sent away");
    let (first, second) = proven_settle(
        &mut engine,
        4,
        facts,
        "",
        vec![proving_attempt("op-3", "w1", &home, &away)],
        false,
    );
    for window in ["w1", "w2", "w3"] {
        assert_eq!(
            row(&second, window).workspace,
            away,
            "{window} settled away"
        );
    }
    revs_stable(&first, &second, &["w1", "w2", "w3"]);
    assert_settled(&engine, "modal-on-modal numbered send");
}

fn accepted_batched(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    queued: &[crate::world_report::BatchedCommand],
) -> (
    crate::world_report::WorldReplyV4,
    Vec<crate::world_report::BatchDisposition>,
) {
    let issue = crate::world_engine::EventIssue {
        owner: crate::ids::OwnerId::parse("adapter-1").expect("owner"),
        correlation: crate::ids::CorrelationId::parse(&report.request_id).expect("correlation"),
    };
    match engine.handle_report_v4_batched(report, &issue, queued) {
        (crate::world_run_v4::V4RunOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted batch, got {other:?}"),
    }
}

fn modal_chain_facts() -> Vec<WindowFact> {
    let mut w2 = sfact("w2", "out-a", 100);
    transient(&mut w2, "w1");
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    vec![sfact("w1", "out-a", 0), w2, w3]
}

fn assert_chain_batch_cancelled(
    engine: &mut WorldEngine,
    reply: &crate::world_report::WorldReplyV4,
    settlements: &[crate::world_report::BatchDisposition],
    away: &str,
    pending_was_on: &str,
) {
    for settlement in settlements {
        assert!(
            matches!(
                settlement.disposition,
                crate::world_report::CommandDisposition::Executed(_)
            ),
            "batch command must execute; got {settlement:?}"
        );
    }
    assert_eq!(row(reply, "w1").workspace, away, "root sent away");
    assert_eq!(
        reply.focus_request, None,
        "stay-send cancels pending focus on {pending_was_on} (whole modal chain moves)"
    );
    assert!(
        engine.tx(|tx| tx.world.focus.pending_focus.is_none()),
        "retained pending focus on {pending_was_on} is cancelled"
    );
    assert_ne!(
        engine.tx(|tx| tx.world.focus.logical_focus_cursor.clone()),
        Some(WindowId(pending_was_on.to_owned())),
        "logical cursor stops naming {pending_was_on}"
    );
}

/// User 2026-12-25 stay-send cancellation covers the whole modal
/// chain: sending the deepest dialog swaps the mover to the root, so
/// a pending focus on the intermediate dialog cancels too.
#[test]
fn batched_focus_intermediate_then_send_deepest_dialog_stay_cancels_pending() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let facts = modal_chain_facts();
    let introduced = accepted(&mut engine, &report(2, facts.clone(), None, None, ""));
    for window in ["w2", "w3"] {
        assert_eq!(
            row(&introduced, window).workspace,
            home,
            "{window} homed at root"
        );
    }
    let focus_w2 = WorldCommand::Focus {
        window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
    };
    let send_w3_stay = WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: WorkspaceId(away.clone()),
        follow: false,
    };
    let (reply, settlements) = accepted_batched(
        &mut engine,
        &report(3, facts.clone(), Some(10), Some(focus_w2), "w3"),
        &[crate::world_report::BatchedCommand::new(11, send_w3_stay)],
    );
    assert_chain_batch_cancelled(&mut engine, &reply, &settlements, &away, "w2");
}

/// Sending the root without follow moves every dialog in its chain,
/// so a pending focus on the deepest dialog cancels too.
#[test]
fn batched_focus_deepest_then_send_root_stay_cancels_pending() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let facts = modal_chain_facts();
    let introduced = accepted(&mut engine, &report(2, facts.clone(), None, None, ""));
    for window in ["w2", "w3"] {
        assert_eq!(
            row(&introduced, window).workspace,
            home,
            "{window} homed at root"
        );
    }
    let focus_w3 = WorldCommand::Focus {
        window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
    };
    let send_w1_stay = WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: WorkspaceId(away.clone()),
        follow: false,
    };
    let (reply, settlements) = accepted_batched(
        &mut engine,
        &report(3, facts.clone(), Some(10), Some(focus_w3), "w1"),
        &[crate::world_report::BatchedCommand::new(11, send_w1_stay)],
    );
    assert_chain_batch_cancelled(&mut engine, &reply, &settlements, &away, "w3");
}

fn ho_fact(window: &str, native: &str, x: i32) -> WindowFact {
    let mut row = sfact(window, "out-a", x);
    row.sticky = Some(false);
    row.suppression_available = Some(true);
    row.native_workspace = crate::world_report::NativeWorkspaceFact::Value(native.to_owned());
    row
}

fn ho_report(
    seq: u64,
    windows: Vec<WindowFact>,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    focused: &str,
    current: &str,
) -> WorldReportV4 {
    let natives = ["native-1", "native-2"];
    let counts: Vec<u32> = natives
        .iter()
        .map(|native| {
            windows
                .iter()
                .filter(|w| {
                    matches!(
                        &w.native_workspace,
                        crate::world_report::NativeWorkspaceFact::Value(n)
                        if n == native
                    )
                })
                .count() as u32
        })
        .collect();
    let mut report = report(seq, windows, command_seq, command, focused);
    report.native = vec![crate::world_report::NativeObservation {
        output: OutputId("out-a".to_owned()),
        native_order: vec!["native-1".to_owned(), "native-2".to_owned()],
        current_native: Some(current.to_owned()),
        occupancy: counts
            .into_iter()
            .enumerate()
            .map(|(i, count)| crate::world_report::NativeOccupancy {
                native: format!("native-{}", i + 1),
                count: Some(count),
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }];
    report
}

fn host_owned_root_and_dialog() -> (WorldEngine, Vec<WindowFact>, String, String) {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            native_selector_scope: crate::connection::NativeSelectorScope::AllOutputs,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("host-owned generation");
    let mut w2 = ho_fact("w2", "native-2", 100);
    transient(&mut w2, "w1");
    let facts = vec![ho_fact("w1", "native-1", 0), w2];
    let boot = accepted(
        &mut engine,
        &ho_report(1, facts.clone(), None, None, "w1", "native-1"),
    );
    let ring = ring_ids(&boot, "out-a");
    assert_eq!(ring.len(), 2, "host-owned boot ring: {ring:?}");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    assert_eq!(row(&boot, "w2").workspace, away, "dialog own home");
    assert_eq!(row(&boot, "w1").workspace, home, "root stays home");
    (engine, facts, home, away)
}

fn assert_pending_survives(
    engine: &mut WorldEngine,
    reply: &crate::world_report::WorldReplyV4,
    settlements: &[crate::world_report::BatchDisposition],
    expected: &str,
    context: &str,
) {
    for settlement in settlements {
        assert!(
            matches!(
                settlement.disposition,
                crate::world_report::CommandDisposition::Executed(_)
            ),
            "{context}: settlement executed, got {settlement:?}"
        );
    }
    let pending = reply
        .focus_request
        .as_ref()
        .unwrap_or_else(|| panic!("{context}: stay-send kept pending focus on {expected}"));
    assert_eq!(
        pending.target,
        crate::world_report::FocusTarget::Window(WindowId(expected.to_owned())),
        "{context}: pending target"
    );
    assert_eq!(
        engine.tx(|tx| tx.world.focus.pending_focus.clone().map(|p| p.target)),
        Some(crate::world_report::FocusTarget::Window(WindowId(
            expected.to_owned(),
        ))),
        "{context}: retained pending"
    );
    assert_eq!(
        engine.tx(|tx| tx.world.focus.logical_focus_cursor.clone()),
        Some(WindowId(expected.to_owned())),
        "{context}: cursor still names {expected}"
    );
}

#[test]
fn host_owned_send_dialog_stay_keeps_pending_on_owner() {
    let (mut engine, facts, home, away) = host_owned_root_and_dialog();
    // Pending focus on the owner root from an earlier report.
    let (focused, _) = crate::world_v4_support_tests::accepted_with_settlements(
        &mut engine,
        &ho_report(
            5,
            facts.clone(),
            Some(12),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            }),
            "w2",
            "native-2",
        ),
    );
    assert_eq!(
        focused.focus_request.as_ref().map(|p| p.target.clone()),
        Some(crate::world_report::FocusTarget::Window(WindowId(
            "w1".to_owned()
        ))),
        "pending on owner retained before send"
    );
    // Send the dialog itself (sole member of away) home without follow.
    // On a host-owned host it moves alone; the owner did not move, so
    // its pending focus must survive.
    let (reply, settlements) = crate::world_v4_support_tests::accepted_with_settlements(
        &mut engine,
        &ho_report(
            6,
            facts.clone(),
            Some(13),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(home.clone()),
                follow: false,
            }),
            "w2",
            "native-2",
        ),
    );
    assert_eq!(row(&reply, "w2").workspace, home, "dialog sent home alone");
    assert_pending_survives(&mut engine, &reply, &settlements, "w1", "dialog send");
    let _ = away;
}

#[test]
fn host_owned_send_root_stay_keeps_pending_on_dialog() {
    let (mut engine, facts, _home, away) = host_owned_root_and_dialog();
    // Pending focus on the dialog from an earlier report.
    let (focused, _) = crate::world_v4_support_tests::accepted_with_settlements(
        &mut engine,
        &ho_report(
            5,
            facts.clone(),
            Some(12),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            }),
            "w1",
            "native-1",
        ),
    );
    assert_eq!(
        focused.focus_request.as_ref().map(|p| p.target.clone()),
        Some(crate::world_report::FocusTarget::Window(WindowId(
            "w2".to_owned()
        ))),
        "pending on dialog retained before send"
    );
    // Send the root (sole member of home) away without follow. Core
    // does not home dialogs with their root on a host-owned host, so
    // the dialog did not move and its pending focus must survive.
    let (reply, settlements) = crate::world_v4_support_tests::accepted_with_settlements(
        &mut engine,
        &ho_report(
            6,
            facts.clone(),
            Some(13),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(away.clone()),
                follow: false,
            }),
            "w1",
            "native-1",
        ),
    );
    assert_eq!(row(&reply, "w1").workspace, away, "root sent away");
    assert_eq!(
        row(&reply, "w2").workspace,
        away,
        "dialog keeps its own home (already away)"
    );
    assert_pending_survives(&mut engine, &reply, &settlements, "w2", "root send");
}

#[test]
fn modal_on_nonmodal_dialog_on_app_send_moves_only_the_pair() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let mut w2 = sfact("w2", "out-a", 100);
    nonmodal_dialog(&mut w2, "w1");
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w2");
    let facts = vec![sfact("w1", "out-a", 0), w2, w3];
    let introduced = accepted(&mut engine, &report(2, facts.clone(), None, None, ""));
    assert_eq!(row(&introduced, "w1").workspace, home);
    assert_eq!(
        row(&introduced, "w3").workspace,
        home,
        "modal dialog takes the non-modal dialog's home (walk stops there)"
    );
    let sent = send(&mut engine, 3, "w3", &away, facts.clone());
    assert_eq!(row(&sent, "w2").workspace, away, "pair root sent away");
    assert_eq!(row(&sent, "w1").workspace, home, "app stays home");
    let (first, second) = proven_settle(
        &mut engine,
        4,
        facts,
        "",
        vec![proving_attempt("op-3", "w2", &home, &away)],
        false,
    );
    assert_eq!(row(&second, "w1").workspace, home, "app never moved");
    for window in ["w2", "w3"] {
        assert_eq!(
            row(&second, window).workspace,
            away,
            "{window} settled away"
        );
    }
    revs_stable(&first, &second, &["w1", "w2", "w3"]);
    assert_settled(&engine, "modal-on-nonmodal send");
}

#[test]
fn modal_send_with_refused_root_moves_nothing_and_mints_nothing() {
    let (mut engine, home, away, _boot) = two_window_boot(caps_level());
    // Occupy the trailing spare so a numbered send takes the create
    // path; a refused root must roll that creation back.
    let _sent = send(&mut engine, 2, "w2", &away, both_facts());
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w1");
    let facts_modal = vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100), w3];
    let _ = accepted(&mut engine, &report(3, facts_modal.clone(), None, None, ""));
    let _ = proven_settle(
        &mut engine,
        4,
        facts_modal.clone(),
        "",
        vec![proving_attempt("op-2", "w2", &home, &away)],
        false,
    );
    // Make the root sticky: it can no longer be sent.
    let mut sticky_root = sfact("w1", "out-a", 0);
    sticky_root.sticky = Some(true);
    let mut w3 = sfact("w3", "out-a", 200);
    transient(&mut w3, "w1");
    let facts = vec![sticky_root, sfact("w2", "out-a", 100), w3];
    let _ = plain(&mut engine, 7, facts.clone(), "");
    let ring_before = ring_ids(&plain(&mut engine, 8, facts.clone(), ""), "out-a");
    let counter_before = engine.world.workspace.creation_counter;
    let refused_report = report(
        9,
        facts.clone(),
        Some(9),
        Some(WorldCommand::SendNumbered {
            window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            source: crate::world_report::SendSource::Explicit(OutputId("out-a".to_owned())),
            index: 0,
            follow: false,
        }),
        "w3",
    );
    let (outcome, dispositions) = engine.handle_report(&refused_report, &[]);
    let reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted reply with refused command, got {other:?}"),
    };
    assert!(
        matches!(
            dispositions.first().map(|d| &d.disposition),
            Some(crate::world_report::CommandDisposition::Refused(_))
        ),
        "sticky root send refuses, got {dispositions:?}"
    );
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring_before,
        "no leftover workspace from the refused numbered send"
    );
    assert_eq!(
        engine.world.workspace.creation_counter, counter_before,
        "trailing creation rolled back"
    );
    assert_eq!(row(&reply, "w3").workspace, home, "dialog never moved");
    assert_eq!(
        row(&reply, "w2").workspace,
        away,
        "spare occupant never moved"
    );
    assert_settled(&engine, "refused root numbered send");
    let later = plain(&mut engine, 10, facts, "");
    assert_eq!(ring_ids(&later, "out-a"), ring_before);
    assert_eq!(row(&later, "w3").workspace, home, "dialog stays home");
    assert_settled(&engine, "refused root after repeat");
}

#[test]
fn dialog_modal_flip_settles_with_stable_revisions() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let modal = modal_facts();
    let mut nonmodal_w2 = sfact("w2", "out-a", 100);
    nonmodal_dialog(&mut nonmodal_w2, "w1");
    let nonmodal = vec![sfact("w1", "out-a", 0), nonmodal_w2];
    // Both on away: send the root, prove it.
    let _ = accepted(&mut engine, &report(2, modal.clone(), None, None, ""));
    let _sent = send(&mut engine, 3, "w1", &away, modal.clone());
    let _ = proven_settle(
        &mut engine,
        4,
        modal.clone(),
        "",
        vec![proving_attempt("op-3", "w1", &home, &away)],
        false,
    );
    // Flip to non-modal while on away: dialog keeps its away home.
    let flipped = plain(&mut engine, 7, nonmodal.clone(), "");
    let hide_rev = row(&flipped, "w2")
        .visibility
        .expect("non-modal dialog hides on its own away home")
        .revision;
    assert_eq!(row(&flipped, "w2").workspace, away);
    let repeated = plain(&mut engine, 8, nonmodal.clone(), "");
    assert_eq!(
        row(&repeated, "w2").visibility.map(|t| t.revision),
        Some(hide_rev),
        "non-modal flip settles with a stable revision"
    );
    // Send the root back home: the now-ordinary dialog stays away.
    let _back = send(&mut engine, 9, "w1", &home, nonmodal.clone());
    let (first, second) = proven_settle(
        &mut engine,
        10,
        nonmodal.clone(),
        "",
        vec![proving_attempt("op-9", "w1", &away, &home)],
        false,
    );
    assert_eq!(row(&second, "w1").workspace, home, "root returned");
    assert_eq!(
        row(&second, "w2").workspace,
        away,
        "ordinary dialog stays on away"
    );
    revs_stable(&first, &second, &["w1", "w2"]);
    // Flip back to modal: dialog takes its root's home again.
    let reflipped = plain(&mut engine, 13, modal.clone(), "");
    assert_eq!(
        row(&reflipped, "w2").workspace,
        home,
        "modal again: dialog follows its root home"
    );
    let shown_rev = row(&reflipped, "w2")
        .visibility
        .expect("modal dialog shown on root home")
        .revision;
    assert!(row(&reflipped, "w2").visibility.is_some_and(|t| t.shown));
    let repeated = plain(&mut engine, 14, modal, "");
    assert_eq!(
        row(&repeated, "w2").visibility.map(|t| t.revision),
        Some(shown_rev),
        "modal flip settles with a stable revision"
    );
    assert_settled(&engine, "modal flip");
}

#[test]
fn broken_modal_chain_send_is_refused_and_neither_moves() {
    // A modal cycle resolves to no root: the window it blocks cannot
    // be moved, so the send is refused and neither window moves
    // (contract amendment 2026-12-24), never the sent window alone.
    let mut engine = engine_with_caps(caps_level());
    let mut w1 = sfact("w1", "out-a", 0);
    transient(&mut w1, "w2");
    let mut w2 = sfact("w2", "out-a", 100);
    transient(&mut w2, "w1");
    let boot = accepted(
        &mut engine,
        &report(1, vec![w1.clone(), w2.clone()], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    for window in ["w1", "w2"] {
        assert!(
            row(&boot, window).visibility.is_none(),
            "{window} broken chain publishes no hide"
        );
    }
    let send_report = report(
        2,
        vec![w1.clone(), w2.clone()],
        Some(2),
        Some(WorldCommand::Send {
            window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: WorkspaceId(away.clone()),
            follow: false,
        }),
        "w1",
    );
    let (outcome, dispositions) = engine.handle_report(&send_report, &[]);
    let sent = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted reply with refused command, got {other:?}"),
    };
    assert!(
        matches!(
            dispositions.first().map(|d| &d.disposition),
            Some(crate::world_report::CommandDisposition::Refused(_))
        ),
        "broken-root modal send must refuse, got {dispositions:?}"
    );
    assert!(sent.transfers.is_empty(), "refused send mints no transfer");
    assert_eq!(row(&sent, "w1").workspace, home, "sent side never moves");
    assert_eq!(
        row(&sent, "w2").workspace,
        home,
        "cycle partner never moves"
    );
    let later = plain(&mut engine, 3, vec![w1, w2], "");
    assert_eq!(row(&later, "w1").workspace, home, "cycle stays home");
    assert_eq!(row(&later, "w2").workspace, home, "cycle stays home");
    assert_settled(&engine, "broken modal chain refused send");
}

#[test]
fn modal_dialog_with_unmanaged_or_held_root_send_is_refused() {
    // Unmanaged root: the owner is absent from the staged facts, so
    // the dialog's root cannot be moved and the send is refused.
    let mut engine = engine_with_caps(caps_level());
    let mut dialog = sfact("w2", "out-a", 100);
    transient(&mut dialog, "ghost-owner");
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![sfact("w1", "out-a", 0), dialog.clone()],
            None,
            None,
            "",
        ),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let send_report = report(
        2,
        vec![sfact("w1", "out-a", 0), dialog.clone()],
        Some(2),
        Some(WorldCommand::Send {
            window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: WorkspaceId(away.clone()),
            follow: false,
        }),
        "w2",
    );
    let (outcome, dispositions) = engine.handle_report(&send_report, &[]);
    let sent = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted reply with refused command, got {other:?}"),
    };
    assert!(
        matches!(
            dispositions.first().map(|d| &d.disposition),
            Some(crate::world_report::CommandDisposition::Refused(_))
        ),
        "unmanaged-root modal send must refuse, got {dispositions:?}"
    );
    assert!(sent.transfers.is_empty(), "refused send mints no transfer");
    assert_eq!(row(&sent, "w2").workspace, home, "dialog never moves alone");

    // Held root: the owner rides a narrowly held row this report.
    let facts = modal_facts();
    let mut held_engine = engine_with_caps(caps_level());
    let _boot = accepted(&mut held_engine, &report(1, facts.clone(), None, None, ""));
    let mut held_report = report(
        2,
        vec![facts[1].clone()],
        Some(2),
        Some(WorldCommand::Send {
            window: crate::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: WorkspaceId(away.clone()),
            follow: false,
        }),
        "w2",
    );
    held_report.held_windows = vec![HeldWindowRow {
        window: WindowId("w1".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    let (outcome, dispositions) = held_engine.handle_report(&held_report, &[]);
    let sent = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted reply with refused command, got {other:?}"),
    };
    assert!(
        matches!(
            dispositions.first().map(|d| &d.disposition),
            Some(crate::world_report::CommandDisposition::Refused(_))
        ),
        "held-root modal send must refuse, got {dispositions:?}"
    );
    assert!(sent.transfers.is_empty(), "refused send mints no transfer");
    assert_eq!(row(&sent, "w2").workspace, home, "dialog never moves alone");
}

#[test]
fn host_owned_modal_dialog_is_not_swapped_to_its_root() {
    let facts = modal_facts();
    let mut host_engine =
        WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("host-owned generation");
    let _ = accepted(&mut host_engine, &report(1, facts.clone(), None, None, ""));
    let tx = crate::world_transaction::WorldTransaction::new(
        &host_engine.connection,
        &[],
        &mut host_engine.world,
    );
    assert_eq!(
        tx.send_subject(&WindowId("w2".to_owned())),
        Some(WindowId("w2".to_owned())),
        "hostOwned:true keeps the sent window itself"
    );
    assert_eq!(
        tx.transient_root(&WindowId("w2".to_owned())),
        crate::world_members::TransientRoot::Root(WindowId("w1".to_owned())),
        "root resolution itself is ungated; only the swap helper gates"
    );
    drop(tx);
    let mut engine = engine_with_caps(caps_level());
    let _ = accepted(&mut engine, &report(1, facts, None, None, ""));
    let tx =
        crate::world_transaction::WorldTransaction::new(&engine.connection, &[], &mut engine.world);
    assert_eq!(
        tx.send_subject(&WindowId("w2".to_owned())),
        Some(WindowId("w1".to_owned())),
        "hostOwned:false swaps a modal dialog send to its root"
    );
}

#[test]
fn modal_none_dialog_is_an_ordinary_window() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
    );
    let ring = ring_ids(&boot, "out-a");
    let (home, away) = (ring[0].clone(), ring[1].clone());
    let mut w2 = sfact("w2", "out-a", 100);
    w2.transient = Some(true);
    w2.modal = None;
    w2.owner = Some(WindowId("w1".to_owned()));
    let facts = vec![sfact("w1", "out-a", 0), w2];
    let introduced = accepted(&mut engine, &report(2, facts.clone(), None, None, ""));
    assert_eq!(
        row(&introduced, "w2").workspace,
        home,
        "own current-view home"
    );
    // Root leaves: a modal-unknown dialog does not follow.
    let _sent = send(&mut engine, 3, "w1", &away, facts.clone());
    let (first, second) = proven_settle(
        &mut engine,
        4,
        facts.clone(),
        "",
        vec![proving_attempt("op-3", "w1", &home, &away)],
        false,
    );
    assert_eq!(row(&second, "w1").workspace, away, "root moved");
    assert_eq!(
        row(&second, "w2").workspace,
        home,
        "modal:None dialog keeps its own home"
    );
    revs_stable(&first, &second, &["w1", "w2"]);
    // Sending it itself moves only it, back to away beside its root.
    let sent = send(&mut engine, 7, "w2", &away, facts.clone());
    assert_eq!(row(&sent, "w2").workspace, away, "dialog itself sent");
    let (first, second) = proven_settle(
        &mut engine,
        8,
        facts,
        "",
        vec![proving_attempt("op-7", "w2", &home, &away)],
        false,
    );
    assert_eq!(row(&second, "w2").workspace, away, "dialog settled away");
    assert_eq!(
        row(&second, "w1").workspace,
        away,
        "root already away, unmoved by this send"
    );
    revs_stable(&first, &second, &["w1", "w2"]);
    assert_settled(&engine, "modal None dialog");
}

fn report2(
    seq: u64,
    windows: Vec<WindowFact>,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    focused: &str,
) -> WorldReportV4 {
    let mut report = report(seq, windows, command_seq, command, focused);
    report.screens.push(screen("out-b", 800));
    report
}

fn cross_attempt(
    op: &str,
    window: &str,
    pre_ws: &str,
    post_ws: &str,
    accepted: bool,
) -> MemberAttempt {
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: post_ws.to_owned(),
        disposition: if accepted {
            FrameSetter::Accepted.into()
        } else {
            FrameSetter::Refused.into()
        },
        pre: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(pre_ws.to_owned()),
        }),
        post: Some(WorkspaceRef::Logical {
            output: if accepted {
                OutputId("out-b".to_owned())
            } else {
                OutputId("out-a".to_owned())
            },
            workspace: WorkspaceId(if accepted {
                post_ws.to_owned()
            } else {
                pre_ws.to_owned()
            }),
        }),
        attempt_ms: 7,
    }
}

#[test]
fn cross_output_follow_freezes_mover_at_destination_and_spends_there() {
    let mut engine = engine_with_caps(caps_plain());
    let boot = accepted(
        &mut engine,
        &report2(
            1,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            None,
            None,
            "",
        ),
    );
    let home_a = ring_ids(&boot, "out-a")[0].clone();
    let dest = ring_ids(&boot, "out-b")[0].clone();
    let sent = accepted(
        &mut engine,
        &report2(
            2,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            Some(2),
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
                direction: crate::directional::Direction::Right,
                follow: true,
            }),
            "w1",
        ),
    );
    assert!(
        sent.transfers.iter().any(
            |t| matches!(&t.kind, crate::world_report::TransferKind::Window(w) if w.0 == "w1")
                && t.target_output.0 == "out-b"
        ),
        "cross follow flight: {:?}",
        sent.transfers
    );
    let request = sent.focus_request.as_ref().expect("follow focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w1"
    );
    assert_eq!(
        request.output.0, "out-b",
        "request slot homes to the destination"
    );
    assert_eq!(
        request.workspace, dest,
        "request slot homes to the destination workspace"
    );
    let after = request.after_shown.as_ref().expect("await-shown envelope");
    let mover = after
        .members
        .iter()
        .find(|member| member.win.0 == "w1")
        .expect("mover frozen in the arrival snapshot");
    assert_eq!(mover.out.0, "out-b");
    assert_eq!(mover.ws, dest);
    assert!(
        row(&sent, "w1").effective_frame.is_some(),
        "mover publishes its destination frame"
    );
    // Arrival settles membership; the request survives while a
    // frozen arrival member is not yet shown.
    // Hidden frozen sibling w3 keeps the request alive on an
    // independent guard (shown-state) while membership settles.
    let mut hidden_w3 = sfact("w3", "out-b", 900);
    hidden_w3.visibility.visible = Some(false);
    let mut settle = report2(
        3,
        vec![sfact("w1", "out-b", 800), hidden_w3],
        None,
        None,
        "w1",
    );
    settle.member_attempts = vec![cross_attempt("op-2", "w1", &home_a, &dest, true)];
    let arrived = accepted(&mut engine, &settle);
    assert!(
        !arrived.transfers.iter().any(
            |t| matches!(&t.kind, crate::world_report::TransferKind::Window(w) if w.0 == "w1")
        ),
        "flight retired: {:?}",
        arrived.transfers
    );
    let pending = arrived
        .focus_request
        .as_ref()
        .expect("follow request survives flight retirement");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w1"
    );
    assert_eq!(pending.output.0, "out-b");
    assert_eq!(pending.workspace, dest);
    // Proven foreground at the destination at the published frames
    // spends the request.
    let mut w1 = sfact("w1", "out-b", 800);
    let mut w3 = sfact("w3", "out-b", 900);
    for member in &after.members {
        let frame = row(&sent, &member.win.0)
            .effective_frame
            .expect("published member frame");
        match member.win.0.as_str() {
            "w1" => w1.rect = Some(frame),
            "w3" => w3.rect = Some(frame),
            other => panic!("unexpected frozen member {other}"),
        }
    }
    let spent = accepted(&mut engine, &report2(4, vec![w1, w3], None, None, "w1"));
    assert!(
        spent.focus_request.is_none(),
        "request spent on proven destination foreground: {:?}",
        spent.focus_request
    );
}

#[test]
fn cross_output_follow_target_workspace_not_in_view_freezes_mover_there() {
    // The destination workspace starts outside the destination view
    // (away_b); the view is switched to it empty, then a directional
    // follow send from the source output targets it while it is in
    // view on neither the mover's source output nor its home ring.
    let mut engine = engine_with_caps(caps_plain());
    let boot = accepted(
        &mut engine,
        &report2(
            1,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            None,
            None,
            "",
        ),
    );
    let view_b = ring_ids(&boot, "out-b")[0].clone();
    let away_b = ring_ids(&boot, "out-b")[1].clone();
    assert_ne!(away_b, view_b);
    let _selected = accepted(
        &mut engine,
        &report2(
            2,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            Some(2),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(away_b.clone()),
            }),
            "w1",
        ),
    );
    let sent = accepted(
        &mut engine,
        &report2(
            3,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            Some(3),
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
                direction: crate::directional::Direction::Right,
                follow: true,
            }),
            "w1",
        ),
    );
    let request = sent.focus_request.as_ref().expect("follow focus request");
    assert_eq!(request.output.0, "out-b");
    assert_eq!(request.workspace, away_b);
    let mover = request
        .after_shown
        .as_ref()
        .expect("await-shown envelope")
        .members
        .iter()
        .find(|member| member.win.0 == "w1")
        .expect("mover frozen at the away destination");
    assert_eq!(mover.out.0, "out-b");
    assert_eq!(mover.ws, away_b);
}

#[test]
fn newest_user_focus_supersedes_cross_output_follow_request() {
    let mut engine = engine_with_caps(caps_plain());
    let _boot = accepted(
        &mut engine,
        &report2(
            1,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            None,
            None,
            "",
        ),
    );
    let _sent = accepted(
        &mut engine,
        &report2(
            2,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            Some(2),
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
                direction: crate::directional::Direction::Right,
                follow: true,
            }),
            "w1",
        ),
    );
    let focused = accepted(
        &mut engine,
        &report2(
            3,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            Some(3),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("w3".to_owned())),
            }),
            "w1",
        ),
    );
    let request = focused
        .focus_request
        .as_ref()
        .expect("newest focus wins the slot");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w3",
        "follow request superseded by newer user focus"
    );
}

#[test]
fn same_output_follow_still_freezes_mover_at_destination() {
    let (mut engine, _home, away, _boot) = two_window_boot(caps_plain());
    let send_report = report(
        2,
        vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
        Some(2),
        Some(WorldCommand::Send {
            window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: WorkspaceId(away.clone()),
            follow: true,
        }),
        "w1",
    );
    let sent = accepted(&mut engine, &send_report);
    let request = sent
        .focus_request
        .as_ref()
        .expect("same-output follow request");
    assert_eq!(request.output.0, "out-a");
    assert_eq!(request.workspace, away);
    let mover = request
        .after_shown
        .as_ref()
        .expect("await-shown envelope")
        .members
        .iter()
        .find(|member| member.win.0 == "w1")
        .expect("same-output mover frozen");
    assert_eq!(mover.out.0, "out-a");
    assert_eq!(mover.ws, away);
}

#[test]
fn cross_output_follow_refused_move_never_spends_at_destination() {
    let mut engine = engine_with_caps(caps_plain());
    let boot = accepted(
        &mut engine,
        &report2(
            1,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            None,
            None,
            "",
        ),
    );
    let home_a = ring_ids(&boot, "out-a")[0].clone();
    let dest = ring_ids(&boot, "out-b")[0].clone();
    let _sent = accepted(
        &mut engine,
        &report2(
            2,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            Some(2),
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
                direction: crate::directional::Direction::Right,
                follow: true,
            }),
            "w1",
        ),
    );
    let mut refused = report2(
        3,
        vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
        None,
        None,
        "w1",
    );
    refused.member_attempts = vec![cross_attempt("op-2", "w1", &home_a, &dest, false)];
    let settled = accepted(&mut engine, &refused);
    assert_eq!(
        row(&settled, "w1").workspace,
        home_a,
        "refused mover stays homed at the source"
    );
    assert!(
        !settled.switch_settled.iter().any(|switch| {
            switch.operation_id == "op-2"
                && switch.focus == crate::world_report::SwitchFocus::Proven
        }),
        "refused move never completes proven: {:?}",
        settled.switch_settled
    );
    let dest_bound = settled.focus_request.as_ref().is_some_and(|request| {
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone()
            == "w1"
            && request.output.0 == "out-b"
            && request.workspace == dest
    });
    assert!(
        !dest_bound,
        "destination-bound follow request spent or held at dest after refusal: {:?}",
        settled.focus_request
    );
}

#[test]
fn cross_output_follow_minimised_mover_never_freezes_at_destination() {
    // A minimised mover under state-neutral caps is route-eligible
    // (the minimised fact does not withhold the route) but the
    // follow-mover freeze gate fails closed on it: the tenant
    // freezes, the mover never does, so no arrival snapshot can
    // claim the mover at the destination.
    let mut engine = engine_with_caps(caps_both());
    let _boot = accepted(
        &mut engine,
        &report2(
            1,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            None,
            None,
            "",
        ),
    );
    let dest = ring_ids(&_boot, "out-b")[0].clone();
    let mut mover = sfact("w1", "out-a", 0);
    mover.minimized = Some(true);
    mover.visibility.visible = Some(false);
    let sent = accepted(
        &mut engine,
        &report2(
            2,
            vec![mover, sfact("w3", "out-b", 800)],
            Some(2),
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
                direction: crate::directional::Direction::Right,
                follow: true,
            }),
            "w1",
        ),
    );
    let frozen_at_dest =
        sent.focus_request
            .as_ref()
            .and_then(|request| request.after_shown.as_ref())
            .is_some_and(|after| {
                after.members.iter().any(|member| {
                    member.win.0 == "w1" && member.out.0 == "out-b" && member.ws == dest
                })
            });
    assert!(
        !frozen_at_dest,
        "minimised mover must fail closed, never freeze at dest: {:?}",
        sent.focus_request
    );
}

#[test]
fn cross_output_follow_held_mover_never_freezes_at_destination() {
    // A genuinely held follow mover: classification hold (a null
    // window_type holds in `classify_window`) in the send report.
    // The route eligibility gate already withholds the follow
    // binding for held windows, and `follow_mover_member` fails
    // closed on the same derived hold if one ever reaches freeze:
    // either way the mover is never frozen at the destination.
    let mut engine = engine_with_caps(caps_plain());
    let boot = accepted(
        &mut engine,
        &report2(
            1,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            None,
            None,
            "",
        ),
    );
    let dest = ring_ids(&boot, "out-b")[0].clone();
    let mut held_mover = sfact("w1", "out-a", 0);
    held_mover.window_type = None;
    let sent = accepted(
        &mut engine,
        &report2(
            2,
            vec![held_mover, sfact("w3", "out-b", 800)],
            Some(2),
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
                direction: crate::directional::Direction::Right,
                follow: true,
            }),
            "w1",
        ),
    );
    let frozen_at_dest =
        sent.focus_request
            .as_ref()
            .and_then(|request| request.after_shown.as_ref())
            .is_some_and(|after| {
                after.members.iter().any(|member| {
                    member.win.0 == "w1" && member.out.0 == "out-b" && member.ws == dest
                })
            });
    assert!(
        !frozen_at_dest,
        "derived-held mover must never freeze at dest: {:?}",
        sent.focus_request
    );

    // Same fail-closed outcome for a held-windows row mover (the
    // row replaces the fact; a duplicate fact row is rejected).
    let mut engine = engine_with_caps(caps_plain());
    let boot = accepted(
        &mut engine,
        &report2(
            1,
            vec![sfact("w1", "out-a", 0), sfact("w3", "out-b", 800)],
            None,
            None,
            "",
        ),
    );
    let dest = ring_ids(&boot, "out-b")[0].clone();
    let mut send_report = report2(
        2,
        vec![sfact("w3", "out-b", 800)],
        Some(2),
        Some(WorldCommand::SendDirectional {
            window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            direction: crate::directional::Direction::Right,
            follow: true,
        }),
        "w1",
    );
    send_report.held_windows = vec![crate::world_report::HeldWindowRow {
        window: WindowId("w1".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: crate::world_report::RowDiagnosticKind::Unreadable,
    }];
    let sent = accepted(&mut engine, &send_report);
    let frozen_at_dest =
        sent.focus_request
            .as_ref()
            .and_then(|request| request.after_shown.as_ref())
            .is_some_and(|after| {
                after.members.iter().any(|member| {
                    member.win.0 == "w1" && member.out.0 == "out-b" && member.ws == dest
                })
            });
    assert!(
        !frozen_at_dest,
        "held-row mover must never freeze at dest: {:?}",
        sent.focus_request
    );
}

fn cross_follow_boot() -> (WorldEngine, String, String) {
    let mut engine = engine_with_caps(caps_both());
    let mut boot_report = report2(
        1,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w3", "out-b", 800),
            sfact("w4", "out-c", 1600),
        ],
        None,
        None,
        "w1",
    );
    boot_report.screens.push(screen("out-c", 1600));
    let boot = accepted(&mut engine, &boot_report);
    let home_a = ring_ids(&boot, "out-a")[0].clone();
    let dest_b = ring_ids(&boot, "out-b")[0].clone();
    let mut send_report = report2(
        2,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w3", "out-b", 800),
            sfact("w4", "out-c", 1600),
        ],
        Some(2),
        Some(WorldCommand::SendDirectional {
            window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            direction: crate::directional::Direction::Right,
            follow: true,
        }),
        "w1",
    );
    send_report.screens.push(screen("out-c", 1600));
    let sent = accepted(&mut engine, &send_report);
    let pending = engine
        .world
        .focus
        .pending_focus
        .clone()
        .expect("follow pick freezes at the destination");
    assert_eq!(
        pending.window_id().expect("window target").0,
        "w1",
        "setup: {sent:?}"
    );
    assert_eq!(pending.output.0, "out-b");
    assert_eq!(pending.workspace, dest_b);
    (engine, home_a, dest_b)
}

fn disconnected_report(seq: u64, windows: Vec<WindowFact>) -> WorldReportV4 {
    let mut report = report2(seq, windows, None, None, "w3");
    report.screens = vec![screen("out-b", 800), screen("out-c", 1600)];
    report
}

fn migration_attempt(op: &str, window: &str, source_ws: &str, target_ws: &str) -> MemberAttempt {
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: target_ws.to_owned(),
        disposition: FrameSetter::Refused.into(),
        pre: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(source_ws.to_owned()),
        }),
        post: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(source_ws.to_owned()),
        }),
        attempt_ms: 7,
    }
}

// Level-triggered owned mode: a held migration whose source output
// is disconnected and whose member is readable on a third output
// loses the displacement shield, so the frozen pick retires.
#[test]
fn level_held_migration_disconnected_source_third_place_retires_pick() {
    let mut engine = engine_with_caps(caps_both());
    let mut boot_report = report2(
        1,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w3", "out-b", 800),
            sfact("w4", "out-c", 1600),
        ],
        None,
        None,
        "w1",
    );
    boot_report.screens.push(screen("out-c", 1600));
    let boot = accepted(&mut engine, &boot_report);
    let home_a = ring_ids(&boot, "out-a")[0].clone();
    let mut migrate = report2(
        2,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w3", "out-b", 800),
            sfact("w4", "out-c", 1600),
        ],
        Some(2),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(home_a.clone()),
        }),
        "w1",
    );
    migrate.screens.push(screen("out-c", 1600));
    let migrated = accepted(&mut engine, &migrate);
    assert!(
        migrated
            .transfers
            .iter()
            .any(|t| matches!(&t.kind, crate::world_report::TransferKind::Migration)),
        "setup: migration flight minted in owned mode: {:?}",
        migrated.transfers
    );
    let mut absent = disconnected_report(
        3,
        vec![sfact("w3", "out-b", 800), sfact("w4", "out-c", 1700)],
    );
    absent.screens.push(screen("out-a", 0));
    absent.inventory_complete = false;
    absent.command_seq = Some(3);
    absent.command = Some(WorldCommand::Focus {
        window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
    });
    absent.focused_global = "w3".to_owned();
    let frozen = accepted(&mut engine, &absent);
    let pending = engine
        .world
        .focus
        .pending_focus
        .clone()
        .expect("setup: explicit pick freezes at the migration target");
    assert_eq!(
        pending.window_id().expect("window target").0,
        "w1",
        "setup: {frozen:?}"
    );
    assert_eq!(pending.output.0, "out-b");
    assert_eq!(pending.workspace, home_a);
    let mut calm = disconnected_report(
        4,
        vec![
            sfact("w1", "out-a", 0),
            sfact("w3", "out-b", 800),
            sfact("w4", "out-c", 1700),
        ],
    );
    calm.screens.push(screen("out-a", 0));
    let kept = accepted(&mut engine, &calm);
    assert_eq!(
        kept.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("w1"),
        "setup: calm keep at the flight source"
    );
    let dest_b = home_a.clone();
    let mut third = disconnected_report(
        5,
        vec![
            sfact("w1", "out-c", 1600),
            sfact("w3", "out-b", 800),
            sfact("w4", "out-c", 1700),
        ],
    );
    third.member_attempts = vec![migration_attempt("op-2", "w1", &home_a, &dest_b)];
    let reply = accepted(&mut engine, &third);
    assert!(
        !engine
            .world
            .staged
            .screens
            .iter()
            .any(|s| s.output.0 == "out-a")
            && !engine
                .world
                .staged
                .held_screens
                .iter()
                .any(|s| s.output.0 == "out-a"),
        "setup: source output disconnected"
    );
    let home_c = engine
        .world
        .staged
        .homing
        .get(&WindowId("w1".to_owned()))
        .cloned();
    assert!(
        home_c.as_ref().is_some_and(|home| home.output.0 == "out-c"),
        "setup: member readable at a third place: {home_c:?}"
    );
    assert!(
        engine.world.settlement.retained.iter().any(|flight| {
            flight.target.held
                && matches!(
                    &flight.target.kind,
                    crate::world_report::TransferKind::Migration
                )
                && flight.members.iter().any(|m| m.0 == "w1")
        }),
        "setup: refusal holds the migration flight: {:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|f| (f.target.operation_id.clone(), f.target.held))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        engine.world.focus.pending_focus, None,
        "held third-place pick retires in level-triggered mode"
    );
    assert!(
        reply.focus_request.is_none(),
        "no dead pick republishes: {:?}",
        reply.focus_request
    );
}

// Genuinely displaced control: same owned follow, source output
// disconnected, flight unheld, member readable at the frozen
// destination scope. The pick survives source loss.
#[test]
fn level_unheld_follow_displaced_member_keeps_pick() {
    let (mut engine, _home_a, _dest_b) = cross_follow_boot();
    // Hidden frozen sibling w3 keeps arrival unproven on an
    // independent guard; w1 itself stays shown at the destination.
    let mut hidden_w3 = sfact("w3", "out-b", 900);
    hidden_w3.visibility.visible = Some(false);
    let mut gone = disconnected_report(
        3,
        vec![
            sfact("w1", "out-b", 800),
            hidden_w3,
            sfact("w4", "out-c", 1700),
        ],
    );
    gone.focused_global = "w1".to_owned();
    let reply = accepted(&mut engine, &gone);
    assert!(
        !engine.world.settlement.retained.iter().any(|flight| {
            flight.target.held
                && matches!(
                    &flight.target.kind,
                    crate::world_report::TransferKind::Window(w) if w.0 == "w1"
                )
        }),
        "setup: flight stays unheld"
    );
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|p| p.window_id())
            .map(|window| window.0.as_str()),
        Some("w1"),
        "displaced member keeps its pick"
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("w1"),
        "kept pick republishes"
    );
}

// --- Captured-shape regressions (live devkit capture, 2026-12-25) ---
// Shapes replayed from broker TEMP-DUMP captures of the private GNOME
// devkit run: two virtual outputs, extension-inhibited (suppression
// owned, host-hidden) facts while a view is away.

fn hidden_fact(window: &str, output: &str, x: i32) -> WindowFact {
    let mut fact = sfact(window, output, x);
    fact.visibility.visible = Some(false);
    fact.visibility.suppression_owned = Some(true);
    fact.host_hidden = Some(true);
    fact
}

/// Windows shape (`tiler-windows` capture): our own SW_HIDE
/// suppression reads visible=false with suppression owned, while the
/// DWM cloak (`host_hidden`) reads false - a cloaked window is a
/// different, host-hidden state the switch does not reveal.
fn windows_hidden_fact(window: &str, output: &str, x: i32) -> WindowFact {
    let mut fact = sfact(window, output, x);
    fact.visibility.visible = Some(false);
    fact.visibility.suppression_owned = Some(true);
    fact.host_hidden = Some(false);
    fact
}

/// F4 live shape: plain switch away and back. At the switch-back
/// report the member facts are still suppression-owned hidden (the
/// extension inhibits them while away) and nothing is focused. The
/// designed behaviour is a focus grant for the member on the
/// restored view; the live reply carried `focusReq=None` on every
/// capture and focus stayed unset.
#[test]
fn plain_switch_back_grants_focus_to_restored_member() {
    let (mut engine, home, away, _boot) = two_window_boot(caps_both());
    plain(&mut engine, 2, both_facts(), "w1");
    let hidden_away = vec![
        hidden_fact("w1", "out-a", 0),
        hidden_fact("w2", "out-a", 100),
    ];
    accepted(
        &mut engine,
        &report(
            3,
            hidden_away.clone(),
            Some(3),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 2,
            }),
            "",
        ),
    );
    let _ = away;
    let back = accepted(
        &mut engine,
        &report(
            4,
            hidden_away,
            Some(4),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 1,
            }),
            "",
        ),
    );
    let _ = home;
    let grant = back
        .focus_request
        .as_ref()
        .expect("switch back to a non-empty workspace grants focus");
    assert_eq!(
        grant
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w1",
        "grant targets the restored member"
    );
}

/// Guard for the switch-back grant: genuinely ineligible restored
/// members (minimised, or hidden by someone other than our own
/// suppression) still complete the switch focusless.
#[test]
fn plain_switch_back_stays_focusless_for_genuinely_ineligible_members() {
    for name in ["minimized", "foreign-hidden"] {
        let (mut engine, home, _away, _boot) = two_window_boot(caps_both());
        plain(&mut engine, 2, both_facts(), "w1");
        let mut facts = vec![
            hidden_fact("w1", "out-a", 0),
            hidden_fact("w2", "out-a", 100),
        ];
        match name {
            "minimized" => {
                facts[0].minimized = Some(true);
                facts[1].minimized = Some(true);
            }
            _ => {
                facts[0].visibility.suppression_owned = Some(false);
                facts[1].visibility.suppression_owned = Some(false);
            }
        }
        accepted(
            &mut engine,
            &report(
                3,
                facts.clone(),
                Some(3),
                Some(WorldCommand::SelectNumbered {
                    output: Some(OutputId("out-a".to_owned())),
                    index: 2,
                }),
                "",
            ),
        );
        let back = accepted(
            &mut engine,
            &report(
                4,
                facts,
                Some(4),
                Some(WorldCommand::SelectNumbered {
                    output: Some(OutputId("out-a".to_owned())),
                    index: 1,
                }),
                "",
            ),
        );
        let _ = home;
        assert!(
            back.focus_request.is_none(),
            "{name} members complete focusless: {:?}",
            back.focus_request
        );
    }
}

/// Captured-shape regression (live devkit capture, 2026-12-25): a
/// window first homed on out-a and then observed on out-b leaves a
/// minimized restore slot in out-a's session (convergence stores one
/// when the tiled leaf leaves the domain). When the window later
/// turns host-hidden on out-b, that stale slot must not claim its
/// one reply row at out-a: the row homed away from the member home
/// gets no level visibility, and the extension fail-closes, leaving
/// the window hidden forever. The row must stay at out-b with
/// controlled visibility, hidden while away and shown on return.
#[test]
fn stale_slot_in_former_domain_does_not_steal_hidden_rehomed_window() {
    let mut engine = engine_with_caps(caps_both());
    let mut boot_report = report(1, vec![sfact("w1", "out-a", 0)], None, None, "");
    boot_report.screens.push(screen("out-b", 800));
    let boot = accepted(&mut engine, &boot_report);
    let ring_a = ring_ids(&boot, "out-a");
    let ring_b = ring_ids(&boot, "out-b");
    assert!(ring_a.len() >= 2, "out-a ring: {ring_a:?}");
    assert!(
        !ring_b.is_empty(),
        "out-b boots a view workspace: {ring_b:?}"
    );
    let home_b = ring_b[0].clone();

    let two_screens = |seq: u64,
                       windows: Vec<WindowFact>,
                       command_seq: Option<u64>,
                       command: Option<WorldCommand>,
                       focused: &str| {
        let mut report = report(seq, windows, command_seq, command, focused);
        report.screens.push(screen("out-b", 800));
        report
    };

    // w2 born on out-a: tiled leaf (and member home) in out-a's domain.
    let born = accepted(
        &mut engine,
        &two_screens(
            2,
            vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
            None,
            None,
            "",
        ),
    );
    assert_eq!(row(&born, "w2").output.0, "out-a");

    // External move to out-b: w2 re-homes to out-b; out-a's session
    // convergence stores a minimized restore slot for the departed leaf.
    let moved = accepted(
        &mut engine,
        &two_screens(
            3,
            vec![sfact("w1", "out-a", 0), sfact("w2", "out-b", 800)],
            None,
            None,
            "",
        ),
    );
    let moved_row = row(&moved, "w2");
    assert_eq!(moved_row.output.0, "out-b");
    assert_eq!(moved_row.workspace, home_b);
    assert!(
        moved_row.visibility.expect("moved window shows").shown,
        "w2 shown on out-b after the external move"
    );

    // Switch out-b away: w2 hides under level visibility at out-b.
    let away = accepted(
        &mut engine,
        &two_screens(
            4,
            vec![sfact("w1", "out-a", 0), sfact("w2", "out-b", 800)],
            Some(4),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-b".to_owned())),
                index: 2,
            }),
            "",
        ),
    );
    let away_row = row(&away, "w2");
    assert_eq!(away_row.output.0, "out-b");
    assert_eq!(away_row.workspace, home_b);
    assert!(
        !away_row.visibility.expect("away window hides").shown,
        "w2 hidden while out-b is away"
    );

    // The extension now inhibits w2: host-hidden facts on out-b.
    // Its reply row must remain homed at out-b with controlled
    // visibility, never claimed by the stale out-a slot.
    let hidden = accepted(
        &mut engine,
        &two_screens(
            5,
            vec![sfact("w1", "out-a", 0), hidden_fact("w2", "out-b", 800)],
            None,
            None,
            "",
        ),
    );
    let hidden_row = row(&hidden, "w2");
    assert_eq!(
        hidden_row.output.0, "out-b",
        "hidden row stays homed at the member home, not the stale slot domain"
    );
    assert_eq!(hidden_row.workspace, home_b);
    assert_eq!(
        hidden_row.visibility_authority,
        ScopeAuthority::Controlled,
        "hidden row carries controlled visibility authority"
    );
    assert!(
        !hidden_row
            .visibility
            .expect("hidden row publishes level visibility")
            .shown,
        "w2 still hidden while out-b is away"
    );

    // Switch back with the same hidden facts: w2 is shown again.
    let back = accepted(
        &mut engine,
        &two_screens(
            6,
            vec![sfact("w1", "out-a", 0), hidden_fact("w2", "out-b", 800)],
            Some(6),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-b".to_owned())),
                index: 1,
            }),
            "",
        ),
    );
    let back_row = row(&back, "w2");
    assert_eq!(back_row.output.0, "out-b");
    assert_eq!(back_row.workspace, home_b);
    assert!(
        back_row
            .visibility
            .expect("switch-back publishes level visibility")
            .shown,
        "w2 shown again after switching back"
    );
}

/// Count rows published for one lifetime: the one-row invariant is
/// about the count as much as the home.
fn rows_for(reply: &crate::world_report::WorldReplyV4, window: &str) -> usize {
    reply
        .windows
        .iter()
        .filter(|row| row.lifetime.0 == window)
        .count()
}

/// Boot shape shared by the stale-slot attack probes below: w1 on
/// out-a, then w2 born on out-a and externally moved to out-b, which
/// leaves a minimized restore slot in out-a's domain. Returns the
/// engine plus out-a's home workspace id.
fn rehomed_w2_engine() -> (WorldEngine, String, String) {
    let mut engine = engine_with_caps(caps_both());
    let mut boot_report = report(1, vec![sfact("w1", "out-a", 0)], None, None, "");
    boot_report.screens.push(screen("out-b", 800));
    let boot = accepted(&mut engine, &boot_report);
    let home_b = ring_ids(&boot, "out-b")[0].clone();
    let two_screens = |seq: u64, windows: Vec<WindowFact>| {
        let mut report = report(seq, windows, None, None, "");
        report.screens.push(screen("out-b", 800));
        report
    };
    let born = accepted(
        &mut engine,
        &two_screens(2, vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)]),
    );
    let home_a = row(&born, "w2").workspace.clone();
    let moved = accepted(
        &mut engine,
        &two_screens(3, vec![sfact("w1", "out-a", 0), sfact("w2", "out-b", 800)]),
    );
    assert_eq!(row(&moved, "w2").output.0, "out-b");
    (engine, home_a, home_b)
}

fn two_screen_report(
    seq: u64,
    windows: Vec<WindowFact>,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    let mut report = report(seq, windows, command_seq, command, "");
    report.screens.push(screen("out-b", 800));
    report
}

/// Genuinely minimized after re-homing: w2 minimizes on out-b, so
/// both domains now hold a restore slot (the stale out-a one and the
/// current out-b one). The one row must stay at out-b through the
/// minimize, the unminimize, and a later move back to out-a.
#[test]
fn minimized_after_rehome_keeps_one_row_at_current_home() {
    let (mut engine, home_a, home_b) = rehomed_w2_engine();

    let mut minimized = sfact("w2", "out-b", 800);
    minimized.minimized = Some(true);
    let minimized_reply = accepted(
        &mut engine,
        &two_screen_report(4, vec![sfact("w1", "out-a", 0), minimized], None, None),
    );
    assert_eq!(
        rows_for(&minimized_reply, "w2"),
        1,
        "minimized re-homed window keeps exactly one row: {:?}",
        minimized_reply
            .windows
            .iter()
            .filter(|r| r.lifetime.0 == "w2")
            .collect::<Vec<_>>()
    );
    let minimized_row = row(&minimized_reply, "w2");
    assert_eq!(minimized_row.output.0, "out-b");
    assert_eq!(minimized_row.workspace, home_b);
    assert_eq!(
        minimized_row.frame_authority,
        ScopeAuthority::Hold(crate::world_report::HoldReason::Minimized),
        "current-home slot publishes the minimized hold"
    );

    let restored = accepted(
        &mut engine,
        &two_screen_report(
            5,
            vec![sfact("w1", "out-a", 0), sfact("w2", "out-b", 800)],
            None,
            None,
        ),
    );
    assert_eq!(rows_for(&restored, "w2"), 1, "unminimize keeps one row");
    let restored_row = row(&restored, "w2");
    assert_eq!(restored_row.output.0, "out-b");
    assert_eq!(restored_row.workspace, home_b);
    assert!(
        restored_row.visibility.expect("restored shows").shown,
        "w2 shown at out-b after unminimize"
    );

    let back_home = accepted(
        &mut engine,
        &two_screen_report(
            6,
            vec![sfact("w1", "out-a", 0), sfact("w2", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(rows_for(&back_home, "w2"), 1, "move back keeps one row");
    let back_row = row(&back_home, "w2");
    assert_eq!(back_row.output.0, "out-a");
    assert_eq!(back_row.workspace, home_a);
}

/// Held after re-homing: w2 minimizes on out-b (its out-b leaf is
/// replaced by the current slot there), then its fact is replaced by
/// a held row on out-b. With no live leaf anywhere, the stale out-a
/// slot is the only lane that could wrongly claim the row at out-a;
/// the held row must stay at out-b.
#[test]
fn held_after_rehome_keeps_one_row_at_current_home() {
    let (mut engine, _home_a, home_b) = rehomed_w2_engine();
    let mut minimized = sfact("w2", "out-b", 800);
    minimized.minimized = Some(true);
    let _ = accepted(
        &mut engine,
        &two_screen_report(4, vec![sfact("w1", "out-a", 0), minimized], None, None),
    );
    let mut held_report = two_screen_report(5, vec![sfact("w1", "out-a", 0)], None, None);
    held_report.held_windows = vec![crate::world_report::HeldWindowRow {
        window: WindowId("w2".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-b".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: crate::world_report::RowDiagnosticKind::Unreadable,
    }];
    let held = accepted(&mut engine, &held_report);
    assert_eq!(
        rows_for(&held, "w2"),
        1,
        "held re-homed window keeps exactly one row: {:?}",
        held.windows
            .iter()
            .filter(|r| r.lifetime.0 == "w2")
            .collect::<Vec<_>>()
    );
    let held_row = row(&held, "w2");
    assert_eq!(held_row.output.0, "out-b");
    assert_eq!(held_row.workspace, home_b);
}

/// Sole-minimized former domain: out-a's only remaining lifetime is
/// the stale slot (its sole window moved to out-b and minimized
/// there). The sole-minimized scope lane must not claim the row at
/// out-a; the current out-b slot publishes it.
#[test]
fn sole_minimized_stale_slot_does_not_claim_rehomed_minimized_window() {
    let mut engine = engine_with_caps(caps_both());
    let mut boot_report = report(1, vec![sfact("w1", "out-a", 0)], None, None, "");
    boot_report.screens.push(screen("out-b", 800));
    let boot = accepted(&mut engine, &boot_report);
    let home_b = ring_ids(&boot, "out-b")[0].clone();

    let moved = accepted(
        &mut engine,
        &two_screen_report(2, vec![sfact("w1", "out-b", 800)], None, None),
    );
    assert_eq!(row(&moved, "w1").output.0, "out-b");

    let mut minimized = sfact("w1", "out-b", 800);
    minimized.minimized = Some(true);
    let minimized_reply = accepted(
        &mut engine,
        &two_screen_report(3, vec![minimized], None, None),
    );
    assert_eq!(
        rows_for(&minimized_reply, "w1"),
        1,
        "sole stale slot keeps exactly one row: {:?}",
        minimized_reply
            .windows
            .iter()
            .filter(|r| r.lifetime.0 == "w1")
            .collect::<Vec<_>>()
    );
    let minimized_row = row(&minimized_reply, "w1");
    assert_eq!(minimized_row.output.0, "out-b");
    assert_eq!(minimized_row.workspace, home_b);
}

/// Floating-only workspace: the sole member is a floating exception
/// and the remembered target. A visible switch-back grants it focus
/// through the carrier lane (canonical memory carries floats without
/// tiled preference); the suppression-hidden switch-back must grant
/// the same window, not fall through to a tiled sibling or nothing.
#[test]
fn floating_only_workspace_restores_remembered_focus_when_suppression_hidden() {
    for name in ["visible", "suppression-hidden"] {
        let mut engine = engine_with_caps(caps_both());
        let boot = accepted(
            &mut engine,
            &report(1, vec![sfact("w1", "out-a", 0)], None, None, ""),
        );
        let ring = ring_ids(&boot, "out-a");
        assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");

        let floated = accepted(
            &mut engine,
            &report(
                2,
                vec![sfact("w1", "out-a", 0)],
                Some(2),
                Some(WorldCommand::Operation(
                    crate::boundary::CoreCommand::ToggleFloat {
                        window: crate::directional::WindowSubject::Window(WindowId(
                            "w1".to_owned(),
                        )),
                        float_rect: None,
                    },
                )),
                "w1",
            ),
        );
        assert!(
            row(&floated, "w1").floating,
            "sole member floats after ToggleFloat"
        );
        // Record w1 as the workspace's remembered focus.
        let _ = accepted(
            &mut engine,
            &report(
                3,
                vec![sfact("w1", "out-a", 0)],
                Some(3),
                Some(WorldCommand::Focus {
                    window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
                }),
                "w1",
            ),
        );

        let facts = || match name {
            "visible" => vec![sfact("w1", "out-a", 0)],
            _ => vec![hidden_fact("w1", "out-a", 0)],
        };
        accepted(
            &mut engine,
            &report(
                4,
                facts(),
                Some(4),
                Some(WorldCommand::SelectNumbered {
                    output: Some(OutputId("out-a".to_owned())),
                    index: 2,
                }),
                "",
            ),
        );
        let back = accepted(
            &mut engine,
            &report(
                5,
                facts(),
                Some(5),
                Some(WorldCommand::SelectNumbered {
                    output: Some(OutputId("out-a".to_owned())),
                    index: 1,
                }),
                "",
            ),
        );
        let grant = back
            .focus_request
            .as_ref()
            .unwrap_or_else(|| panic!("{name} floating-only switch-back grants focus"));
        assert_eq!(
            grant
                .target
                .window_id()
                .expect("window focus target")
                .0
                .clone(),
            "w1",
            "{name} grant targets the floating remembered member"
        );
    }
}

/// Sticky remembered target, suppression-hidden on switch-back: the
/// visible control grants through the carrier sticky rule (same
/// output suffices); the suppression-hidden shape stages homing on
/// the away view and must grant through the same rule.
#[test]
fn sticky_remembered_focus_restores_when_suppression_hidden() {
    for name in ["visible", "suppression-hidden"] {
        let mut caps = caps_both();
        caps.native_sticky = true;
        let mut engine = engine_with_caps(caps);
        let sticky_fact = || {
            let mut fact = sfact("w1", "out-a", 0);
            fact.sticky = Some(true);
            fact
        };
        // With native sticky supported, a null sticky fact holds its
        // window (and its domain), so every fact carries sticky truth.
        let plain_fact = || {
            let mut fact = sfact("w2", "out-a", 100);
            fact.sticky = Some(false);
            fact
        };
        let hidden_plain_fact = || {
            let mut fact = hidden_fact("w2", "out-a", 100);
            fact.sticky = Some(false);
            fact
        };
        let _boot = accepted(
            &mut engine,
            &report(1, vec![sticky_fact(), plain_fact()], None, None, ""),
        );
        let settled = accepted(
            &mut engine,
            &report(2, vec![sticky_fact(), plain_fact()], None, None, "w1"),
        );
        let ring = ring_ids(&settled, "out-a");
        assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
        let _focus_reply = accepted(
            &mut engine,
            &report(
                3,
                vec![sticky_fact(), plain_fact()],
                Some(3),
                Some(WorldCommand::Focus {
                    window: crate::directional::WindowSubject::Window(WindowId("w1".to_owned())),
                }),
                "w1",
            ),
        );

        let facts = || match name {
            "visible" => vec![sticky_fact(), plain_fact()],
            _ => vec![
                {
                    let mut fact = hidden_fact("w1", "out-a", 0);
                    fact.sticky = Some(true);
                    fact
                },
                hidden_plain_fact(),
            ],
        };
        accepted(
            &mut engine,
            &report(
                4,
                facts(),
                Some(4),
                Some(WorldCommand::SelectNumbered {
                    output: Some(OutputId("out-a".to_owned())),
                    index: 2,
                }),
                "",
            ),
        );
        let back = accepted(
            &mut engine,
            &report(
                5,
                facts(),
                Some(5),
                Some(WorldCommand::SelectNumbered {
                    output: Some(OutputId("out-a".to_owned())),
                    index: 1,
                }),
                "",
            ),
        );
        let grant = back
            .focus_request
            .as_ref()
            .unwrap_or_else(|| panic!("{name} sticky switch-back grants focus"));
        assert_eq!(
            grant
                .target
                .window_id()
                .expect("window focus target")
                .0
                .clone(),
            "w1",
            "{name} grant targets the sticky remembered member"
        );
    }
}

fn suppressed(fact: &mut WindowFact) {
    fact.visibility.visible = Some(false);
    fact.visibility.suppression_owned = Some(true);
}

fn release_caps() -> HostCapabilities {
    HostCapabilities {
        native_sticky: true,
        ..caps_level()
    }
}

fn sticky_fact(window: &str, output: &str, x: i32, sticky: bool) -> WindowFact {
    let mut fact = sfact(window, output, x);
    fact.sticky = Some(sticky);
    fact
}

/// Boot under native-sticky caps: sticky-null facts hold there, so
/// the boot facts carry explicit sticky values.
fn sticky_two_window_boot() -> (WorldEngine, String, String) {
    let mut engine = engine_with_caps(release_caps());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![
                sticky_fact("w1", "out-a", 0, false),
                sticky_fact("w2", "out-a", 100, false),
            ],
            None,
            None,
            "",
        ),
    );
    let ring = ring_ids(&boot, "out-a");
    assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
    (engine, ring[0].clone(), ring[1].clone())
}

fn sticky_pair() -> Vec<WindowFact> {
    vec![
        sticky_fact("w1", "out-a", 0, false),
        sticky_fact("w2", "out-a", 100, false),
    ]
}

#[test]
fn release_sticky_window_we_hid() {
    // D2: w2 was hidden by us on the away workspace, then became
    // native-sticky. The level lane must publish a controlled
    // shown:true release (the adapters only un-hide on that), with
    // a revision stable across repeated reports.
    let (mut engine, _home, away) = sticky_two_window_boot();
    let _sent = send(&mut engine, 2, "w2", &away, sticky_pair());
    let mut w2 = sticky_fact("w2", "out-a", 100, true);
    suppressed(&mut w2);
    let facts = || vec![sticky_fact("w1", "out-a", 0, false), w2.clone()];
    let first = plain(&mut engine, 3, facts(), "");
    let target = row(&first, "w2")
        .visibility
        .expect("suppressed-by-us sticky window gets a release target");
    assert!(target.shown, "release shows the window: {target:?}");
    assert_eq!(
        row(&first, "w2").visibility_authority,
        ScopeAuthority::Controlled,
        "release is controlled when the actuation gates pass"
    );
    let second = plain(&mut engine, 4, facts(), "");
    assert_eq!(
        row(&second, "w2").visibility.map(|t| t.revision),
        Some(target.revision),
        "release revision is stable while the facts stand"
    );
}

#[test]
fn excluded_window_we_hid_is_rowless_no_release_target() {
    // D2 rowless sub-case (known gap, not intended behaviour): a
    // privileged flip drops membership and the publish row entirely,
    // so no decoration lane can carry a release target for the
    // window we hid, and the GNOME adapter does not release a hidden
    // window whose row disappears - the inhibition stands. Closing
    // this needs adapter-side fail-open (or publish-row synthesis);
    // pinned here so the gap stays visible instead of silently
    // stranding. No adapter edit is made by this change.
    let (mut engine, _home, away, _boot) = two_window_boot(caps_level());
    let _sent = send(&mut engine, 2, "w2", &away, both_facts());
    let mut w2 = sfact("w2", "out-a", 100);
    w2.privileged = Some(true);
    suppressed(&mut w2);
    let later = plain(&mut engine, 3, vec![sfact("w1", "out-a", 0), w2], "");
    assert!(
        later.windows.iter().all(|row| row.lifetime.0 != "w2"),
        "privileged window publishes no row to carry a release: {:?}",
        later
            .windows
            .iter()
            .map(|row| row.lifetime.0.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn native_owned_window_we_hid_is_rowless_no_release_target() {
    // D2 rowless sub-case (known gap, not intended behaviour):
    // owned=true also classifies excluded, so the window drops its
    // row like the privileged case above; the release lane covers
    // rowed windows only, and the GNOME adapter does not release a
    // hidden window whose row disappears. Same pinned gap as above.
    let (mut engine, _home, away, _boot) = two_window_boot(caps_level());
    let _sent = send(&mut engine, 2, "w2", &away, both_facts());
    let mut w2 = sfact("w2", "out-a", 100);
    w2.owned = Some(true);
    suppressed(&mut w2);
    let later = plain(&mut engine, 3, vec![sfact("w1", "out-a", 0), w2], "");
    assert!(
        later.windows.iter().all(|row| row.lifetime.0 != "w2"),
        "native-owned window publishes no row to carry a release: {:?}",
        later
            .windows
            .iter()
            .map(|row| row.lifetime.0.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn release_broken_root_dialog_we_hid() {
    // D2: a mutual-transient cycle breaks both roots; the member
    // we hid on the away workspace must be released shown, while
    // the still-visible partner publishes nothing.
    let mut engine = engine_with_caps(caps_level());
    let mut w1 = sfact("w1", "out-a", 0);
    transient(&mut w1, "w2");
    let mut w2 = sfact("w2", "out-a", 100);
    transient(&mut w2, "w1");
    let pair = || vec![w1.clone(), w2.clone()];
    let boot = accepted(&mut engine, &report(1, pair(), None, None, ""));
    let ring = ring_ids(&boot, "out-a");
    assert!(ring.len() >= 2, "owned plus trailing: {ring:?}");
    let away = ring[1].clone();
    let _sent = send(&mut engine, 2, "w1", &away, pair());
    let mut dialog = w1.clone();
    suppressed(&mut dialog);
    let later = plain(&mut engine, 3, vec![dialog, w2], "");
    let target = row(&later, "w1")
        .visibility
        .expect("suppressed-by-us broken-root dialog gets a release target");
    assert!(target.shown, "release shows the dialog: {target:?}");
    assert_eq!(
        row(&later, "w1").visibility_authority,
        ScopeAuthority::Controlled,
    );
    assert!(
        row(&later, "w2").visibility.is_none(),
        "the visible partner was never hidden by us: no target"
    );
}

#[test]
fn release_held_while_inventory_incomplete() {
    // D2 fail-closed half: with the inventory incomplete the
    // release target publishes shown:true but only as a Hold, never
    // a controlled write.
    let (mut engine, _home, away) = sticky_two_window_boot();
    let _sent = send(&mut engine, 2, "w2", &away, sticky_pair());
    let mut w2 = sticky_fact("w2", "out-a", 100, true);
    suppressed(&mut w2);
    let mut incomplete = report(
        3,
        vec![sticky_fact("w1", "out-a", 0, false), w2],
        None,
        None,
        "",
    );
    incomplete.inventory_complete = false;
    let later = accepted(&mut engine, &incomplete);
    let target = row(&later, "w2")
        .visibility
        .expect("release target still publishes while held");
    assert!(target.shown, "release shows the window: {target:?}");
    assert_eq!(
        row(&later, "w2").visibility_authority,
        ScopeAuthority::Hold(crate::world_report::HoldReason::IncompleteInventory),
        "incomplete inventory fails closed, never a controlled write"
    );
}

#[test]
fn no_release_when_suppression_unproven() {
    // D2 unreadable half: without proof we hid it
    // (suppression_owned unknown), no target at all publishes for
    // the ineligible window.
    let (mut engine, _home, away) = sticky_two_window_boot();
    let _sent = send(&mut engine, 2, "w2", &away, sticky_pair());
    let mut w2 = sticky_fact("w2", "out-a", 100, true);
    w2.visibility.visible = Some(false);
    w2.visibility.suppression_owned = None;
    let later = plain(
        &mut engine,
        3,
        vec![sticky_fact("w1", "out-a", 0, false), w2],
        "",
    );
    assert!(
        row(&later, "w2").visibility.is_none(),
        "unproven suppression publishes nothing"
    );
}

fn caps_windows_like() -> HostCapabilities {
    // Windows analogue: suppression lane without level-triggered
    // visibility and without state-neutral suppression.
    HostCapabilities {
        window_suppression: true,
        maximize: true,
        ..Default::default()
    }
}

/// D9: a known-minimised window is never route-eligible, even under
/// state-neutral suppression (the minimised lane stays untouched; a
/// window we merely hid is not minimised and stays eligible).
#[test]
fn minimized_window_route_ineligible_under_state_neutral() {
    let (mut engine, home, _away, _boot) = two_window_boot(caps_both());
    let mut w1 = sfact("w1", "out-a", 0);
    w1.minimized = Some(true);
    w1.host_hidden = Some(true);
    w1.visibility.visible = Some(false);
    w1.visibility.suppression_owned = Some(true);
    let _ = plain(&mut engine, 2, vec![w1, sfact("w2", "out-a", 100)], "");
    let home_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(home),
    };
    assert!(
        !engine.tx(|tx| tx.selection_route_eligible(
            &WindowId("w1".to_owned()),
            &home_key,
            &BTreeSet::new()
        )),
        "known-minimised window never takes the suppression route"
    );
}

/// Item 12b: the remembered window is closed or minimised while the
/// workspace was suppression-hidden, so every tiled leaf sits in the
/// minimized slots. The MRU fallback must still find the eligible
/// sibling instead of completing focusless.
#[test]
fn switch_back_focuses_sibling_from_slot_when_remembered_closed_or_minimized() {
    for name in ["closed", "minimized"] {
        let (mut engine, _home, _away, _boot) = two_window_boot(caps_both());
        plain(&mut engine, 2, both_facts(), "w1");
        let hidden_away = vec![
            hidden_fact("w1", "out-a", 0),
            hidden_fact("w2", "out-a", 100),
        ];
        accepted(
            &mut engine,
            &report(
                3,
                hidden_away,
                Some(3),
                Some(WorldCommand::SelectNumbered {
                    output: Some(OutputId("out-a".to_owned())),
                    index: 2,
                }),
                "",
            ),
        );
        let mut w1h = hidden_fact("w1", "out-a", 0);
        if name == "minimized" {
            w1h.minimized = Some(true);
        }
        let mut while_away = report(
            4,
            match name {
                "closed" => vec![hidden_fact("w2", "out-a", 100)],
                _ => vec![w1h, hidden_fact("w2", "out-a", 100)],
            },
            None,
            None,
            "",
        );
        if name == "closed" {
            while_away.closed = vec![WindowId("w1".to_owned())];
        }
        let away_facts = while_away.windows.clone();
        let _ = accepted(&mut engine, &while_away);
        let back = accepted(
            &mut engine,
            &report(
                5,
                away_facts,
                Some(5),
                Some(WorldCommand::SelectNumbered {
                    output: Some(OutputId("out-a".to_owned())),
                    index: 1,
                }),
                "",
            ),
        );
        let grant = back
            .focus_request
            .unwrap_or_else(|| panic!("{name} switch-back grants the sibling"));
        assert_eq!(
            grant
                .target
                .window_id()
                .expect("window focus target")
                .0
                .clone(),
            "w2",
            "{name} remembered window gone: sibling in the slot takes focus"
        );
    }
}

/// Item 12a (Windows caps): a cloaked remembered window whose
/// suppression availability is unknown will not be shown by this
/// reply, so focus falls to the eligible sibling the combined
/// switch reveals.
#[test]
fn switch_back_skips_remembered_without_suppression_availability() {
    let (mut engine, _home, _away, _boot) = two_window_boot(caps_windows_like());
    plain(&mut engine, 2, both_facts(), "w1");
    let mut w1h = windows_hidden_fact("w1", "out-a", 0);
    w1h.suppression_available = None;
    let facts = || vec![w1h.clone(), windows_hidden_fact("w2", "out-a", 100)];
    accepted(
        &mut engine,
        &report(
            3,
            facts(),
            Some(3),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 2,
            }),
            "",
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            4,
            facts(),
            Some(4),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 1,
            }),
            "",
        ),
    );
    let grant = back.focus_request.expect("eligible sibling grants focus");
    assert_eq!(
        grant
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w2",
        "window this reply cannot show never takes focus: {grant:?}"
    );
}

/// Item 12a (level caps): a remembered window with an unknown
/// visibility pair cannot be shown by the level lane this reply, so
/// focus falls to the eligible sibling.
#[test]
fn switch_back_skips_remembered_with_unknown_visibility_pair() {
    let (mut engine, _home, _away, _boot) = two_window_boot(caps_both());
    plain(&mut engine, 2, both_facts(), "w1");
    let mut w1h = hidden_fact("w1", "out-a", 0);
    w1h.visibility.visible = None;
    let facts = || vec![w1h.clone(), hidden_fact("w2", "out-a", 100)];
    accepted(
        &mut engine,
        &report(
            3,
            facts(),
            Some(3),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 2,
            }),
            "",
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            4,
            facts(),
            Some(4),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 1,
            }),
            "",
        ),
    );
    let grant = back.focus_request.expect("eligible sibling grants focus");
    assert_eq!(
        grant
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w2",
        "window this reply cannot show never takes focus: {grant:?}"
    );
}

/// Item 12a regression guard (Windows caps): a plain SW_HIDE
/// suppressed remembered member (the real Windows fact shape) IS
/// shown by the combined switch in this reply, so the switch-back
/// grant stays on it.
#[test]
fn windows_suppressed_switch_back_grants_remembered_member() {
    let (mut engine, _home, _away, _boot) = two_window_boot(caps_windows_like());
    plain(&mut engine, 2, both_facts(), "w1");
    let facts = || {
        vec![
            windows_hidden_fact("w1", "out-a", 0),
            windows_hidden_fact("w2", "out-a", 100),
        ]
    };
    accepted(
        &mut engine,
        &report(
            3,
            facts(),
            Some(3),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 2,
            }),
            "",
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            4,
            facts(),
            Some(4),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 1,
            }),
            "",
        ),
    );
    let grant = back
        .focus_request
        .expect("suppressed remembered member grants focus on switch-back");
    assert_eq!(
        grant
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "w1"
    );
}

/// Finding 5 regression (Windows caps, through full reports): the
/// remembered-focus showability rule matches what the selection
/// lane publishes, so on switch-back a remembered member this reply
/// cannot show - fullscreen, DWM-cloaked (`host_hidden` true), or
/// with unknown minimised state - never takes the grant (the
/// eligible sibling does), and a gesture barrier withholds every
/// grant.
#[test]
fn windows_switch_back_skips_remembered_that_reply_cannot_show() {
    for name in ["fullscreen", "cloaked", "minimized-unknown", "gesture"] {
        let (mut engine, _home, _away, _boot) = two_window_boot(caps_windows_like());
        plain(&mut engine, 2, both_facts(), "w1");
        let mut w1 = windows_hidden_fact("w1", "out-a", 0);
        match name {
            "fullscreen" => w1.fullscreen = Some(true),
            "cloaked" => w1.host_hidden = Some(true),
            "minimized-unknown" => w1.minimized = None,
            _ => {}
        }
        let w2 = windows_hidden_fact("w2", "out-a", 100);
        accepted(
            &mut engine,
            &report(
                3,
                vec![w1.clone(), w2.clone()],
                Some(3),
                Some(WorldCommand::SelectNumbered {
                    output: Some(OutputId("out-a".to_owned())),
                    index: 2,
                }),
                "",
            ),
        );
        let mut back = report(
            4,
            vec![w1, w2],
            Some(4),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 1,
            }),
            "",
        );
        if name == "gesture" {
            back.gesture_barrier = true;
        }
        let reply = accepted(&mut engine, &back);
        if name == "gesture" {
            assert!(
                reply.focus_request.is_none(),
                "gesture barrier withholds the switch-back grant: {:?}",
                reply.focus_request
            );
        } else if name == "minimized-unknown" {
            // Unknown minimised state also holds the staged domain,
            // so no candidate survives: the remembered window must
            // never take the grant either way.
            assert!(
                reply.focus_request.as_ref().is_none_or(|grant| grant
                    .target
                    .window_id()
                    .expect("window focus target")
                    .0
                    .clone()
                    != "w1"),
                "minimized-unknown remembered window never grants: {:?}",
                reply.focus_request
            );
        } else {
            let grant = reply
                .focus_request
                .unwrap_or_else(|| panic!("{name} switch-back grants the eligible sibling"));
            assert_eq!(
                grant
                    .target
                    .window_id()
                    .expect("window focus target")
                    .0
                    .clone(),
                "w2",
                "{name} remembered window is not shown by this reply: {grant:?}"
            );
        }
    }
}

/// Finding 2 regression: a stale selection-lane hide target must
/// not block the level release lane when the window becomes
/// native-sticky; the release overwrites the shown:false target so
/// the window cannot strand hidden.
#[test]
fn release_lane_overwrites_stale_selection_hide_for_sticky() {
    let (mut engine, _home, away) = sticky_two_window_boot();
    let _sent = send(&mut engine, 2, "w2", &away, sticky_pair());
    let suppressed_w1 = || {
        let mut fact = sticky_fact("w1", "out-a", 0, false);
        suppressed(&mut fact);
        fact
    };
    let suppressed_w2 = || {
        let mut fact = sticky_fact("w2", "out-a", 100, false);
        suppressed(&mut fact);
        fact
    };
    let away_facts = || vec![suppressed_w1(), suppressed_w2()];
    accepted(
        &mut engine,
        &report(
            3,
            away_facts(),
            Some(3),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 2,
            }),
            "",
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            4,
            away_facts(),
            Some(4),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: 1,
            }),
            "",
        ),
    );
    assert_eq!(
        row(&back, "w2").visibility.map(|target| target.shown),
        Some(false),
        "selection lane stamped the hide while w2 was off-view: {back:?}"
    );
    let mut w2 = sticky_fact("w2", "out-a", 100, true);
    suppressed(&mut w2);
    let later = plain(&mut engine, 5, vec![suppressed_w1(), w2], "");
    let target = row(&later, "w2")
        .visibility
        .expect("sticky window gets a release target");
    assert!(
        target.shown,
        "release overwrites the stale selection hide: {target:?}"
    );
}

/// Finding 1 regression (through a full report): a minimised window
/// with an outstanding transfer that becomes narrowly held still
/// publishes at its own home with Hold membership, never Controlled
/// from the minimised-slot lane.
#[test]
fn held_minimised_window_with_outstanding_transfer_holds_at_own_home() {
    let (mut engine, _home, away, _boot) = two_window_boot(caps_level());
    let mut w2min = sfact("w2", "out-a", 100);
    w2min.minimized = Some(true);
    plain(
        &mut engine,
        2,
        vec![sfact("w1", "out-a", 0), w2min.clone()],
        "",
    );
    let _sent = send(
        &mut engine,
        3,
        "w2",
        &away,
        vec![sfact("w1", "out-a", 0), w2min.clone()],
    );
    // Still minimised at the source, now derived-held (supported
    // maximise unreadable): the minimised-slot lane must not skip
    // (no transfer target claims it) yet must not grant control.
    let mut w2held = w2min;
    w2held.maximized = None;
    let reply = plain(&mut engine, 4, vec![sfact("w1", "out-a", 0), w2held], "");
    let row = row(&reply, "w2");
    assert_eq!(
        row.workspace, away,
        "logical member home already names the commanded target"
    );
    assert_eq!(
        row.membership_authority,
        ScopeAuthority::Hold(crate::world_report::HoldReason::Unreadable),
        "held window never leaves with Controlled membership"
    );
}

/// Finding 1 regression (through a full report): a hidden-fact
/// window whose derived classification holds, with an outstanding
/// transfer, publishes at its own home with Hold membership, never
/// Controlled from the hidden-fact lane.
#[test]
fn held_hidden_window_with_outstanding_transfer_holds_at_own_home() {
    let (mut engine, _home, away, _boot) = two_window_boot(caps_level());
    let _sent = send(&mut engine, 2, "w2", &away, both_facts());
    let mut w2h = sfact("w2", "out-a", 100);
    w2h.host_hidden = Some(true);
    w2h.maximized = None;
    let reply = plain(&mut engine, 3, vec![sfact("w1", "out-a", 0), w2h], "");
    let row = row(&reply, "w2");
    assert_eq!(
        row.workspace, away,
        "logical member home already names the commanded target"
    );
    assert_eq!(
        row.membership_authority,
        ScopeAuthority::Hold(crate::world_report::HoldReason::Unreadable),
        "derived-held window never leaves with Controlled membership"
    );
}

/// Finding 1 regression (through a full report): a held window homed
/// on a floating-mode workspace publishes Untouched membership,
/// never Controlled and never a Hold.
#[test]
fn held_window_on_floating_workspace_stays_untouched() {
    let (mut engine, home, _away, _boot) = two_window_boot(caps_level());
    plain(&mut engine, 2, both_facts(), "w1");
    accepted(
        &mut engine,
        &report(
            3,
            both_facts(),
            Some(3),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(home.clone()),
                tiled: false,
            }),
            "w1",
        ),
    );
    let mut held_report = report(4, vec![sfact("w1", "out-a", 0)], None, None, "");
    held_report.held_windows = vec![HeldWindowRow {
        window: WindowId("w2".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::Unreadable,
    }];
    let reply = accepted(&mut engine, &held_report);
    let row = row(&reply, "w2");
    assert_eq!(row.workspace, home);
    assert_eq!(
        row.membership_authority,
        ScopeAuthority::Untouched,
        "floating scope home stays untouched"
    );
}

/// Finding 1 regression: a backstop candidate whose home domain is
/// absent from the staged report holds unreadable. Staging builds a
/// domain for every ringed workspace of a live screen, so a report
/// cannot omit a ringed home domain; this leg seeds the omission
/// directly (the only unreachable-by-report state).
#[test]
fn backstop_unstaged_home_holds_unreadable() {
    let (mut engine, home, _away, _boot) = two_window_boot(caps_level());
    plain(&mut engine, 2, both_facts(), "w1");
    let w2 = WindowId("w2".to_owned());
    let home_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(home.clone()),
    };
    engine.tx(|tx| {
        tx.world
            .staged
            .domains
            .retain(|domain| domain.key != home_key);
        let rows = tx.retained_lifetime_backstop_rows(
            &tx.world.staged,
            &mut BTreeSet::new(),
            &BTreeSet::new(),
            None,
        );
        let row = rows
            .iter()
            .find(|row| row.lifetime == w2)
            .expect("backstop row for unstaged w2");
        assert_eq!(
            row.membership_authority,
            ScopeAuthority::Hold(crate::world_report::HoldReason::Unreadable),
            "unstaged home holds unreadable"
        );
    });
}

#[cfg(test)]
#[path = "world_suppressed_visibility_tests.rs"]
mod suppressed_visibility_tests;

#[cfg(test)]
#[path = "world_admission_reveal_tests.rs"]
mod admission_reveal_tests;

#[cfg(test)]
#[path = "world_hidden_tiled_geometry_tests.rs"]
mod hidden_tiled_geometry_tests;
