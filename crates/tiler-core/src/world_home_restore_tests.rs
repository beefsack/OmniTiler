//! Stored-home emit and restore (G4): fresh-handshake placement from the
//! `home` lane of intent records, physical display matching, modal/sticky
//! exclusions, and the level-triggered-visibility gate.

use crate::connection::HostCapabilities;
use crate::directional::{OutputId, WindowId, WindowSubject, WorkspaceId};
use crate::geometry::Rect;
use crate::intent_data::{IntentData, IntentHome, encode_intent_data};
use crate::session::DomainKey;
use crate::size_hints::WindowSizeHints;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    ActivationPolicy, HeldWindowRow, IntentRecord, NativeWorkspaceFact, OutputIdentity,
    PresentationRowV4, RowDiagnosticKind, ScreenReport, VisibilityFact, WORLD_CONTRACT_VERSION,
    WindowFact, WindowType, WorldCommand, WorldReportV4,
};
use crate::world_v4_support_tests::empty_ingress;

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn identity(manufacturer: &str, model: &str, serial: &str, connector: &str) -> OutputIdentity {
    OutputIdentity {
        manufacturer: Some(manufacturer.to_owned()),
        model: Some(model.to_owned()),
        serial: Some(serial.to_owned()),
        connector: Some(connector.to_owned()),
    }
}

fn panel_a() -> OutputIdentity {
    identity("Acme", "PanelOne", "serial-a", "DP-1")
}

fn panel_b() -> OutputIdentity {
    identity("Acme", "PanelTwo", "serial-b", "DP-2")
}

fn screen(output: &str, x: i32, identity: OutputIdentity) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, 0, 800, 600)),
        work_area: Some(rect(x, 0, 800, 600)),
        complete: true,
        scale: 1.0,
        identity,
    }
}

fn fact(window: &str, output: &str, x: i32) -> WindowFact {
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
        window_type: Some(WindowType::Normal),
        activation_policy: Some(ActivationPolicy::Regular),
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

fn caps_level() -> HostCapabilities {
    HostCapabilities {
        window_suppression: true,
        level_triggered_visibility: true,
        maximize: true,
        ..Default::default()
    }
}

fn caps_plain() -> HostCapabilities {
    HostCapabilities {
        window_suppression: true,
        maximize: true,
        ..Default::default()
    }
}

fn engine_with_caps(caps: HostCapabilities) -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", caps).expect("generation")
}

fn report(
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    intent_records: Vec<IntentRecord>,
) -> WorldReportV4 {
    let focused = windows
        .first()
        .map_or_else(String::new, |fact| fact.window.0.clone());
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: seq,
        request_seq: seq,
        request_id: format!("req-{seq}"),
        command_seq,
        command,
        screens,
        windows,
        held_windows: Vec::new(),
        closed: Vec::new(),
        native: Vec::new(),
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: focused.clone(),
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
        intent_records,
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

fn member_home(engine: &WorldEngine, window: &str) -> DomainKey {
    engine
        .world
        .workspace
        .members
        .get(&WindowId(window.to_owned()))
        .unwrap_or_else(|| panic!("missing member {window}"))
        .home
        .clone()
}

fn stored_record(window: &str, intent: &IntentData) -> IntentRecord {
    IntentRecord {
        win: WindowId(window.to_owned()),
        data: encode_intent_data(intent),
    }
}

fn home_only(ordinal: u32, identity: &OutputIdentity) -> IntentData {
    IntentData::new(None, None).with_home(IntentHome {
        ordinal,
        manufacturer: identity.manufacturer.clone(),
        model: identity.model.clone(),
        serial: identity.serial.clone(),
        connector: identity.connector.clone(),
    })
}

fn two_screens() -> Vec<ScreenReport> {
    vec![
        screen("out-a", 0, panel_a()),
        screen("out-b", 800, panel_b()),
    ]
}

fn two_windows() -> Vec<WindowFact> {
    vec![fact("w1", "out-a", 0), fact("w2", "out-b", 800)]
}

#[test]
fn restart_restores_homes_on_two_displays() {
    // Engine A: boot homed by view, then send w1 to out-a's trailing row.
    // The reply carries w1's home at ordinal 1 on panel A and w2's at
    // ordinal 0 on panel B.
    let mut first = engine_with_caps(caps_level());
    let boot = accepted(
        &mut first,
        &report(1, two_screens(), two_windows(), None, None, Vec::new()),
    );
    let ring_a = ring_ids(&boot, "out-a");
    assert!(ring_a.len() >= 2, "owned plus trailing: {ring_a:?}");
    let away = ring_a[1].clone();
    let sent = accepted(
        &mut first,
        &report(
            2,
            two_screens(),
            two_windows(),
            Some(2),
            Some(WorldCommand::Send {
                window: WindowSubject::Window(WindowId("w1".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(away.clone()),
                follow: false,
            }),
            Vec::new(),
        ),
    );
    let emitted: Vec<IntentRecord> = sent
        .intent_desired
        .iter()
        .filter_map(|row| {
            row.data.as_ref().map(|data| IntentRecord {
                win: row.win.clone(),
                data: encode_intent_data(data),
            })
        })
        .collect();
    let w1_row = sent
        .intent_desired
        .iter()
        .find(|row| row.win.0 == "w1")
        .expect("w1 home row");
    let w1_home = w1_row
        .data
        .as_ref()
        .and_then(|data| data.home.clone())
        .expect("w1 emits a home");
    assert_eq!(w1_home.ordinal, 1);
    assert_eq!(w1_home.serial.as_deref(), Some("serial-a"));
    assert_eq!(w1_home.connector.as_deref(), Some("DP-1"));

    // Restart: a fresh engine fed the stored records places each window
    // back on its stored row, not the current view.
    let mut second = engine_with_caps(caps_level());
    let restart = accepted(
        &mut second,
        &report(1, two_screens(), two_windows(), None, None, emitted),
    );
    let ring_a2 = ring_ids(&restart, "out-a");
    let ring_b2 = ring_ids(&restart, "out-b");
    assert_eq!(
        member_home(&second, "w1"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(ring_a2[1].clone()),
        }
    );
    assert_eq!(
        member_home(&second, "w2"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(ring_b2[0].clone()),
        }
    );
    assert!(
        second.world.intent.pending_homes.is_empty(),
        "stored homes consumed on restore"
    );
}

#[test]
fn swapped_connectors_match_by_tuple_not_connector() {
    // Panel A (serial-a) was on DP-1; after the swap its cable lands on
    // DP-2's port while a different panel takes DP-1. The readable tuple
    // match wins over the connector lane.
    let mut other = identity("Acme", "PanelNine", "serial-z", "DP-1");
    other.connector = Some("DP-1".to_owned());
    let screens = vec![
        screen("out-a", 0, other),
        screen(
            "out-b",
            800,
            identity("Acme", "PanelOne", "serial-a", "DP-2"),
        ),
    ];
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            screens,
            two_windows(),
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_a()))],
        ),
    );
    let ring_b = ring_ids(&boot, "out-b");
    assert_eq!(
        member_home(&engine, "w1"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(ring_b[0].clone()),
        },
        "tuple match places w1 on the panel-A screen"
    );
}

#[test]
fn identical_displays_without_serial_are_ambiguous() {
    // Two live panels share a readable tuple; the stored home's connector
    // matches neither, so no lane resolves and the view fallback wins.
    let twin = identity("Acme", "PanelOne", "serial-a", "DP-1");
    let twin2 = identity("Acme", "PanelOne", "serial-a", "DP-2");
    let screens = vec![screen("out-a", 0, twin), screen("out-b", 800, twin2)];
    let stored = IntentData::new(None, None).with_home(IntentHome {
        ordinal: 1,
        manufacturer: Some("Acme".to_owned()),
        model: Some("PanelOne".to_owned()),
        serial: Some("serial-a".to_owned()),
        connector: Some("DP-9".to_owned()),
    });
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            screens,
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &stored)],
        ),
    );
    let ring_a = ring_ids(&boot, "out-a");
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        ring_a[0],
        "ambiguous match falls back to the current view"
    );
}

#[test]
fn missing_display_falls_back_to_view() {
    let gone = identity("Acme", "PanelGone", "serial-gone", "DP-7");
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &gone))],
        ),
    );
    let ring_a = ring_ids(&boot, "out-a");
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        ring_a[0],
        "missing display falls back to the current view"
    );
}

#[test]
fn high_ordinal_creates_rows_up_to_it() {
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(3, &panel_a()))],
        ),
    );
    // Rows are created before publication; trailing convergence may
    // compact the empty intermediates in the same report, so assert the
    // member's row exists in the ring rather than its index.
    let ring = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .expect("out-a ring");
    let home = member_home(&engine, "w1");
    assert!(
        ring.iter().any(|id| id == &home.workspace.0),
        "w1 restored onto a created row: ring={ring:?} home={home:?}"
    );
    assert!(ring.len() >= 2, "ring sane after compaction: {ring:?}");
}

#[test]
fn modal_dialog_never_takes_own_stored_home() {
    let mut dialog = fact("w2", "out-a", 100);
    dialog.transient = Some(true);
    dialog.modal = Some(true);
    dialog.owner = Some(WindowId("w1".to_owned()));
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0), dialog],
            None,
            None,
            vec![
                stored_record("w1", &home_only(0, &panel_a())),
                stored_record("w2", &home_only(3, &panel_a())),
            ],
        ),
    );
    let ring_a = ring_ids(&boot, "out-a");
    assert_eq!(
        member_home(&engine, "w2"),
        member_home(&engine, "w1"),
        "modal dialog takes its root's home"
    );
    assert_eq!(
        member_home(&engine, "w2").workspace.0,
        ring_a[0],
        "dialog not pulled to its stored ordinal"
    );
    assert!(
        ring_a.len() < 4,
        "no rows created for the dialog's stored ordinal: {ring_a:?}"
    );
}

#[test]
fn nonmodal_dialog_restores_own_home() {
    let mut dialog = fact("w2", "out-a", 100);
    dialog.transient = Some(true);
    dialog.modal = Some(false);
    dialog.owner = Some(WindowId("w1".to_owned()));
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0), dialog],
            None,
            None,
            vec![
                stored_record("w1", &home_only(0, &panel_a())),
                stored_record("w2", &home_only(2, &panel_a())),
            ],
        ),
    );
    let ring = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .expect("out-a ring");
    let home = member_home(&engine, "w2");
    assert!(
        ring.iter().any(|id| id == &home.workspace.0) && home.workspace.0 != ring[0],
        "non-modal dialog restores its own stored home: ring={ring:?} home={home:?}"
    );
}

#[test]
fn sticky_window_never_takes_stored_home() {
    let mut sticky_fact = fact("w1", "out-a", 0);
    sticky_fact.sticky = Some(true);
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![sticky_fact],
            None,
            None,
            vec![stored_record("w1", &home_only(4, &panel_a()))],
        ),
    );
    let ring_a = ring_ids(&boot, "out-a");
    assert!(
        ring_a.len() < 5,
        "no rows created for a sticky window's stored home: {ring_a:?}"
    );
    assert!(
        engine.world.intent.pending_homes.is_empty(),
        "sticky skip drops the stored home"
    );
}

#[test]
fn non_gated_host_emits_and_restores_no_home() {
    // Windows-like capabilities (hostOwned false, suppression true, no
    // level-triggered visibility): stored homes are stripped at ingest
    // and no home is ever emitted.
    let mut engine = engine_with_caps(caps_plain());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_a()))],
        ),
    );
    let ring_a = ring_ids(&boot, "out-a");
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        ring_a[0],
        "non-gated host never restores a stored home"
    );
    assert!(
        engine.world.intent.pending_homes.is_empty(),
        "non-gated ingest strips the home lane"
    );
    assert!(
        boot.intent_desired
            .iter()
            .all(|row| row.data.as_ref().is_none_or(|data| data.home.is_none())),
        "non-gated host emits no home: {:?}",
        boot.intent_desired
    );
}

#[test]
fn host_owned_host_emits_no_homes() {
    // KDE-shaped caps (host-owned domains, no level visibility): boot
    // publishes no intent writes at all, byte-identical to pre-home.
    let mut engine = engine_with_caps(HostCapabilities {
        host_owned: true,
        window_suppression: true,
        maximize: true,
        ..Default::default()
    });
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_a()))],
        ),
    );
    assert!(
        boot.intent_desired
            .iter()
            .all(|row| row.data.as_ref().is_none_or(|data| data.home.is_none())),
        "host-owned boot emits no homes: {:?}",
        boot.intent_desired
    );
    assert_eq!(
        boot.intent_desired
            .iter()
            .find(|row| row.win.0 == "w1")
            .and_then(|row| row.data.as_ref().map(encode_intent_data))
            .as_deref(),
        Some("{\"v\":1,\"float\":null,\"stickyPrior\":null}"),
        "host-owned rows keep the pre-home bytes exactly"
    );
    assert!(engine.world.intent.pending_homes.is_empty());
}

#[test]
fn unchanged_reports_keep_stable_intent_bytes() {
    let mut engine = engine_with_caps(caps_level());
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), two_windows(), None, None, Vec::new()),
    );
    let encode_rows = |reply: &crate::world_report::WorldReplyV4| -> Vec<String> {
        reply
            .intent_desired
            .iter()
            .map(|row| match &row.data {
                Some(data) => encode_intent_data(data),
                None => "clear".to_owned(),
            })
            .collect()
    };
    let first_bytes = encode_rows(&first);
    assert!(
        first_bytes.iter().any(|bytes| bytes.contains("\"home\"")),
        "boot emits homes: {first_bytes:?}"
    );
    for seq in [2, 3] {
        let again = accepted(
            &mut engine,
            &report(seq, two_screens(), two_windows(), None, None, Vec::new()),
        );
        assert_eq!(
            encode_rows(&again),
            first_bytes,
            "unchanged report {seq} rewrites no intent bytes"
        );
    }
}

#[test]
fn first_reply_after_restore_is_consistent() {
    // Ordinal 3 does not exist at boot: restore creates the rows. The
    // FIRST reply must already carry the created workspace row, home the
    // window row there, and hide it (away from the current view).
    let mut engine = engine_with_caps(caps_level());
    let reply = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(3, &panel_a()))],
        ),
    );
    let home = member_home(&engine, "w1");
    assert!(
        reply
            .workspaces
            .iter()
            .any(|row| row.id == home.workspace.0 && row.output == home.output),
        "first reply workspaces must contain restored row {}: {:?}",
        home.workspace.0,
        reply.workspaces.iter().map(|r| &r.id).collect::<Vec<_>>()
    );
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .expect("w1 window row in first reply");
    assert_eq!(
        row.workspace, home.workspace.0,
        "window row homes at restored row"
    );
    assert_eq!(row.output, home.output);
    assert_eq!(
        row.visibility.map(|target| target.shown),
        Some(false),
        "away-from-view restored window is hidden in the first reply"
    );
}

#[test]
fn displaced_origin_home_is_preserved_in_stored_record() {
    // out-b disconnects at runtime; w1 lands on the survivor out-a. The
    // stored home must stay the origin (panel B) while reclaim is
    // pending, not be overwritten with the survivor.
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            two_windows(),
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_b()))],
        ),
    );
    let boot_home = boot
        .intent_desired
        .iter()
        .find(|row| row.win.0 == "w1")
        .and_then(|row| row.data.as_ref())
        .and_then(|data| data.home.clone())
        .expect("boot emits w1 home");
    // w1 is on out-b in two_windows(); find its panel from the fact side:
    // boot home must be panel B for the survivor-check below to mean origin.
    assert_eq!(boot_home.serial.as_deref(), Some("serial-b"));
    let survivor_screens = vec![screen("out-a", 0, panel_a())];
    let survivor_windows = vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)];
    let after = accepted(
        &mut engine,
        &report(
            2,
            survivor_screens.clone(),
            survivor_windows.clone(),
            None,
            None,
            Vec::new(),
        ),
    );
    let stored = after
        .intent_desired
        .iter()
        .find(|row| row.win.0 == "w1")
        .and_then(|row| row.data.as_ref())
        .and_then(|data| data.home.clone())
        .expect("w1 home emitted after displacement");
    assert_eq!(
        stored.serial.as_deref(),
        Some("serial-b"),
        "stored home stays the displaced origin while reclaim is pending"
    );
}

#[test]
fn send_onto_guest_row_keeps_origin_home_until_reclaim_then_emits() {
    // Displacement pending: a deliberate send onto the guest row does
    // not store a survivor home; the origin home is preserved. After
    // matched reclaim, home emission resumes on the live lane.
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            two_windows(),
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_b()))],
        ),
    );
    let survivor_screens = vec![screen("out-a", 0, panel_a())];
    let survivor_windows = || vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)];
    let _displaced = accepted(
        &mut engine,
        &report(
            2,
            survivor_screens.clone(),
            survivor_windows(),
            None,
            None,
            Vec::new(),
        ),
    );
    let guest = member_home(&engine, "w1").workspace.0;
    let sent = accepted(
        &mut engine,
        &report(
            3,
            survivor_screens.clone(),
            survivor_windows(),
            Some(3),
            Some(WorldCommand::Send {
                window: WindowSubject::Window(WindowId("w1".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(guest.clone()),
                follow: false,
            }),
            Vec::new(),
        ),
    );
    let stored = sent
        .intent_desired
        .iter()
        .find(|row| row.win.0 == "w1")
        .and_then(|row| row.data.as_ref())
        .and_then(|data| data.home.clone())
        .expect("w1 home retained after guest send");
    assert_eq!(
        stored.serial.as_deref(),
        Some("serial-b"),
        "send onto a guest row follows that workspace back on reclaim; \
         no survivor home is stored while displacement is pending"
    );
    // Matched reclaim: panel B returns, w1 is back on its origin.
    let reclaimed = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            vec![fact("w1", "out-b", 800), fact("w2", "out-b", 900)],
            None,
            None,
            Vec::new(),
        ),
    );
    let ring_b = ring_ids(&reclaimed, "out-b");
    assert!(ring_b.len() >= 2, "origin ring plus trailing: {ring_b:?}");
    let _sent_home = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            vec![fact("w1", "out-b", 800), fact("w2", "out-b", 900)],
            Some(5),
            Some(WorldCommand::Send {
                window: WindowSubject::Window(WindowId("w1".to_owned())),
                target_output: OutputId("out-b".to_owned()),
                target_workspace: WorkspaceId(ring_b[1].clone()),
                follow: false,
            }),
            Vec::new(),
        ),
    );
    let settled = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            vec![fact("w1", "out-b", 800), fact("w2", "out-b", 900)],
            None,
            None,
            Vec::new(),
        ),
    );
    let emitted = settled
        .intent_desired
        .iter()
        .find(|row| row.win.0 == "w1")
        .and_then(|row| row.data.as_ref())
        .and_then(|data| data.home.as_ref())
        .expect("home emission resumes after reclaim");
    assert_eq!(emitted.serial.as_deref(), Some("serial-b"));
    assert_eq!(emitted.ordinal, 1, "emission tracks the live homing again");
}

fn held_seeded(window: &str, output: &str, x: i32, seed: u32) -> WindowFact {
    // Narrow hold: a non-null sticky spelling on a host without native
    // sticky support holds the row this ingest; the seed still derives.
    let mut fact = seeded(window, output, x, Some(seed));
    fact.sticky = Some(false);
    fact
}

#[test]
fn later_stored_record_clears_derived_seed() {
    // Seed derived first (newcomer held this ingest); a stored
    // record arriving in a later ingest clears it. An unresolvable
    // stored home joins the current view - never the seed.
    let mut engine = engine_with_caps(caps_level());
    let _held = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![held_seeded("w1", "out-a", 0, 1)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        engine
            .world
            .intent
            .pending_seeds
            .get(&WindowId("w1".to_owned())),
        Some(&1),
        "seed derived while held"
    );
    let landed = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_b()))],
        ),
    );
    assert!(
        engine.world.intent.pending_seeds.is_empty(),
        "later stored home clears the seed"
    );
    let ring = ring_ids(&landed, "out-a");
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        ring[0],
        "unresolvable stored home joins the current view, never the seed"
    );
    // Same for a float-only stored record arriving later.
    let mut engine = engine_with_caps(caps_level());
    let _held = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![held_seeded("w1", "out-a", 0, 1)],
            None,
            None,
            Vec::new(),
        ),
    );
    let _landed = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &IntentData::new(Some(true), None))],
        ),
    );
    assert!(
        engine.world.intent.pending_seeds.is_empty(),
        "later float-only record clears the seed"
    );
}

#[test]
fn held_newcomer_seed_applies_once_on_admission() {
    let mut engine = engine_with_caps(caps_level());
    let _held = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![held_seeded("w1", "out-a", 0, 1)],
            None,
            None,
            Vec::new(),
        ),
    );
    let boot = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-a", 0, panel_a())],
            vec![seeded("w1", "out-a", 0, None)],
            None,
            None,
            Vec::new(),
        ),
    );
    let ring = ring_ids(&boot, "out-a");
    assert_eq!(
        ring.iter()
            .position(|id| id == &member_home(&engine, "w1").workspace.0),
        Some(1),
        "held seed applies at admission: {ring:?}"
    );
    assert!(engine.world.intent.pending_seeds.is_empty());
}

#[test]
fn u32max_home_and_seed_create_no_rows() {
    // Over-cap ordinals resolve up front: no rows are created for
    // them, for stored homes or seeds alike, and the window joins
    // the current view.
    let mut plain = engine_with_caps(caps_level());
    let plain_boot = accepted(
        &mut plain,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    let baseline = ring_ids(&plain_boot, "out-a").len();
    let mut homed = engine_with_caps(caps_level());
    let homed_boot = accepted(
        &mut homed,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(u32::MAX, &panel_a()))],
        ),
    );
    assert_eq!(
        ring_ids(&homed_boot, "out-a").len(),
        baseline,
        "u32::MAX stored home creates no rows"
    );
    assert_eq!(
        member_home(&homed, "w1").workspace.0,
        ring_ids(&homed_boot, "out-a")[0]
    );
    let mut seeded_engine = engine_with_caps(caps_level());
    let seeded_boot = accepted(
        &mut seeded_engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![seeded("w1", "out-a", 0, Some(u32::MAX))],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        ring_ids(&seeded_boot, "out-a").len(),
        baseline,
        "u32::MAX seed creates no rows"
    );
    assert_eq!(
        member_home(&seeded_engine, "w1").workspace.0,
        ring_ids(&seeded_boot, "out-a")[0]
    );
    assert!(seeded_engine.world.intent.pending_seeds.is_empty());
}

#[test]
fn high_ordinal_compacts_then_stable_and_later_arrival_keeps_order() {
    let mut engine = engine_with_caps(caps_level());
    let one = |seq: u64, windows: Vec<WindowFact>, records: Vec<IntentRecord>| {
        report(
            seq,
            vec![screen("out-a", 0, panel_a())],
            windows,
            None,
            None,
            records,
        )
    };
    let _boot = accepted(
        &mut engine,
        &one(
            1,
            vec![fact("w1", "out-a", 0)],
            vec![stored_record("w1", &home_only(3, &panel_a()))],
        ),
    );
    let w1_row = member_home(&engine, "w1").workspace.0;
    let emitted_ordinal = |reply: &crate::world_report::WorldReplyV4, win: &str| {
        reply
            .intent_desired
            .iter()
            .find(|row| row.win.0 == win)
            .and_then(|row| row.data.as_ref())
            .and_then(|data| data.home.as_ref())
            .map(|home| home.ordinal)
    };
    // Empty intermediates compact away over the next reports; the member
    // keeps its workspace id and the emitted ordinal rewrites once.
    let mut replies = Vec::new();
    for seq in [2, 3, 4] {
        replies.push(accepted(
            &mut engine,
            &one(seq, vec![fact("w1", "out-a", 0)], Vec::new()),
        ));
    }
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        w1_row,
        "member keeps its row id through compaction"
    );
    let ordinals: Vec<Option<u32>> = replies.iter().map(|r| emitted_ordinal(r, "w1")).collect();
    assert_eq!(
        ordinals[1], ordinals[2],
        "ordinal stable after one rewrite: {ordinals:?}"
    );
    // A later arrival with a higher stored ordinal lands after w1.
    let _later = accepted(
        &mut engine,
        &one(
            5,
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)],
            vec![stored_record("w2", &home_only(3, &panel_a()))],
        ),
    );
    let ring = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .expect("ring")
        .clone();
    let at = |win: &str| {
        let ws = member_home(&engine, win).workspace.0;
        ring.iter()
            .position(|id| *id == ws)
            .expect("member in ring")
    };
    assert!(
        at("w2") > at("w1"),
        "later higher ordinal stays after w1: w1@{} w2@{} ring={ring:?}",
        at("w1"),
        at("w2")
    );
}

#[test]
fn sticky_then_unsticky_keeps_home_lane() {
    let mut engine = engine_with_caps(caps_level());
    let screens = vec![screen("out-a", 0, panel_a())];
    let boot = accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    let boot_ord = boot
        .intent_desired
        .iter()
        .find(|row| row.win.0 == "w1")
        .and_then(|row| row.data.as_ref())
        .and_then(|data| data.home.as_ref())
        .map(|home| home.ordinal);
    let mut sticky_fact = fact("w1", "out-a", 0);
    sticky_fact.sticky = Some(true);
    let stuck = accepted(
        &mut engine,
        &report(
            2,
            screens.clone(),
            vec![sticky_fact],
            None,
            None,
            Vec::new(),
        ),
    );
    let unsticky = accepted(
        &mut engine,
        &report(
            3,
            screens,
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    for (label, reply) in [("sticky", &stuck), ("unsticky", &unsticky)] {
        let ord = reply
            .intent_desired
            .iter()
            .find(|row| row.win.0 == "w1")
            .and_then(|row| row.data.as_ref())
            .and_then(|data| data.home.as_ref())
            .map(|home| home.ordinal);
        assert_eq!(ord, boot_ord, "{label} report keeps the home lane");
    }
}

#[test]
fn held_newcomer_keeps_stored_home_until_admission() {
    let mut engine = engine_with_caps(caps_level());
    let mut held_report = report(
        1,
        vec![screen("out-a", 0, panel_a())],
        Vec::new(),
        None,
        None,
        vec![stored_record("w1", &home_only(1, &panel_a()))],
    );
    held_report.held_windows = vec![HeldWindowRow {
        window: WindowId("w1".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    let _held = accepted(&mut engine, &held_report);
    assert!(
        engine
            .world
            .intent
            .pending_homes
            .contains_key(&WindowId("w1".to_owned())),
        "stored home survives while the newcomer is held"
    );
    let _admitted = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    let ring = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .expect("ring")
        .clone();
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        ring[1],
        "stored home applies on admission"
    );
}

#[test]
fn modal_admitted_before_root_ends_on_root_home() {
    let mut dialog = fact("a-dialog", "out-a", 0);
    dialog.transient = Some(true);
    dialog.modal = Some(true);
    dialog.owner = Some(WindowId("z-root".to_owned()));
    let mut engine = engine_with_caps(caps_level());
    let screens = vec![screen("out-a", 0, panel_a())];
    let _first = accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![dialog.clone()],
            None,
            None,
            vec![
                stored_record("a-dialog", &home_only(2, &panel_a())),
                stored_record("z-root", &home_only(0, &panel_a())),
            ],
        ),
    );
    let _second = accepted(
        &mut engine,
        &report(
            2,
            screens,
            vec![dialog, fact("z-root", "out-a", 100)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "a-dialog"),
        member_home(&engine, "z-root"),
        "dialog ends on its root's home once the root is admitted"
    );
}

fn seeded(window: &str, output: &str, x: i32, seed: Option<u32>) -> WindowFact {
    let mut fact = fact(window, output, x);
    fact.home_seed = seed;
    fact
}

#[test]
fn seed_homes_newcomer_on_its_output() {
    // Gated (level-triggered) caps: a first-admission seed homes the
    // newcomer at that ordinal on its own output's ring, creating rows
    // up to it; seed 0 is the current view.
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![
                seeded("w1", "out-a", 0, Some(1)),
                seeded("w2", "out-b", 800, Some(0)),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    let ring_a = ring_ids(&boot, "out-a");
    let ring_b = ring_ids(&boot, "out-b");
    assert_eq!(
        ring_a
            .iter()
            .position(|id| id == &member_home(&engine, "w1").workspace.0),
        Some(1),
        "seed 1 lands on the second row: {ring_a:?}"
    );
    assert_eq!(
        member_home(&engine, "w2"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(ring_b[0].clone()),
        },
        "seed 0 is the current view"
    );
    assert!(
        engine.world.intent.pending_seeds.is_empty(),
        "seeds consumed at admission"
    );
}

#[test]
fn seed_used_once_and_ignored_after_admission() {
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![seeded("w1", "out-a", 0, Some(1))],
            None,
            None,
            Vec::new(),
        ),
    );
    let homed = member_home(&engine, "w1");
    let _again = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            vec![seeded("w1", "out-a", 0, Some(0))],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1"),
        homed,
        "a later seed never re-homes an admitted window"
    );
}

#[test]
fn stored_record_wins_over_seed() {
    // A float-only stored record is still stored intent: the seed is
    // consumed without homing, and the window joins the current view.
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![seeded("w1", "out-a", 0, Some(2))],
            None,
            None,
            vec![stored_record("w1", &IntentData::new(Some(true), None))],
        ),
    );
    let ring = ring_ids(&boot, "out-a");
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        ring[0],
        "float-only stored intent beats the seed"
    );
    assert!(
        engine.world.intent.pending_seeds.is_empty(),
        "seed discarded, not deferred"
    );
    // A stored home likewise beats a conflicting seed.
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![seeded("w1", "out-a", 0, Some(2))],
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_a()))],
        ),
    );
    let ring = ring_ids(&boot, "out-a");
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        ring[0],
        "stored home beats the seed"
    );
}

#[test]
fn seed_ignored_without_gate() {
    // Non-gated caps (no level-triggered visibility): the seed is
    // dropped, no rows are created for it, the window joins the view.
    let mut engine = engine_with_caps(caps_plain());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![seeded("w1", "out-a", 0, Some(2))],
            None,
            None,
            Vec::new(),
        ),
    );
    let ring = ring_ids(&boot, "out-a");
    assert_eq!(member_home(&engine, "w1").workspace.0, ring[0]);
    assert!(
        engine.world.intent.pending_seeds.is_empty(),
        "ungated seed discarded"
    );
}

#[test]
fn high_seed_first_reply_is_consistent() {
    // Mirror of first_reply_after_restore_is_consistent for seeds:
    // ordinal 3 does not exist at boot; the first reply must carry the
    // created rows and hide the seeded window away from the view.
    let mut engine = engine_with_caps(caps_level());
    let reply = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![seeded("w1", "out-a", 0, Some(3))],
            None,
            None,
            Vec::new(),
        ),
    );
    let home = member_home(&engine, "w1");
    assert!(
        reply
            .workspaces
            .iter()
            .any(|row| row.id == home.workspace.0 && row.output == home.output),
        "first reply workspaces must contain seeded row {}: {:?}",
        home.workspace.0,
        reply.workspaces.iter().map(|r| &r.id).collect::<Vec<_>>()
    );
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .expect("w1 window row in first reply");
    assert_eq!(
        row.workspace, home.workspace.0,
        "window row homes at seeded row"
    );
    assert_eq!(row.output, home.output);
    assert_eq!(
        row.visibility.map(|target| target.shown),
        Some(false),
        "away-from-view seeded window is hidden in the first reply"
    );
}

#[test]
fn seed_excludes_sticky_and_modal_newcomers() {
    let mut sticky = seeded("w1", "out-a", 0, Some(2));
    sticky.sticky = Some(true);
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![sticky],
            None,
            None,
            Vec::new(),
        ),
    );
    let ring = ring_ids(&boot, "out-a");
    assert!(
        ring.len() < 3,
        "no rows created for a sticky window's seed: {ring:?}"
    );
    assert!(
        engine.world.intent.pending_seeds.is_empty(),
        "sticky skip drops the seed"
    );
    let mut dialog = seeded("w2", "out-a", 100, Some(2));
    dialog.transient = Some(true);
    dialog.modal = Some(true);
    dialog.owner = Some(WindowId("w1".to_owned()));
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    let _arrived = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0), dialog],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w2"),
        member_home(&engine, "w1"),
        "modal dialog takes its root's home, not its seed"
    );
}

#[test]
fn null_seed_joins_current_view() {
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![seeded("w1", "out-a", 0, None)],
            None,
            None,
            Vec::new(),
        ),
    );
    let ring = ring_ids(&boot, "out-a");
    assert_eq!(member_home(&engine, "w1").workspace.0, ring[0]);
}
