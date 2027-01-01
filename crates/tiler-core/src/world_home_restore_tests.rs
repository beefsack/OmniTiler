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
fn missing_display_homes_on_displaced_row() {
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
    let home = member_home(&engine, "w1");
    assert_ne!(
        home.workspace.0, ring_a[0],
        "missing display homes on a displaced row, not the current view"
    );
    assert!(
        ring_a.iter().any(|id| id == &home.workspace.0),
        "displaced row hosted on the survivor ring: {ring_a:?}"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&ring_a[0]),
        "survivor view unchanged"
    );
    assert_eq!(
        emitted_home(&boot, "w1").map(|h| (h.ordinal, h.serial.clone())),
        Some((1, Some("serial-gone".to_owned()))),
        "stored origin home preserved while displaced"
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
fn intent_clear_while_displaced_preserves_stored_home() {
    // Clearing intent (e.g. unsticking a rule-only float) while the
    // window waits on a displaced row must not erase its stored
    // origin home: the displaced branch repairs the clear row back
    // to a home-only record instead of publishing the delete.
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
    assert_eq!(boot_home.serial.as_deref(), Some("serial-b"));
    let survivor_screens = vec![screen("out-a", 0, panel_a())];
    let survivor_windows = vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)];
    let _displaced = accepted(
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
    // The intent clear an unstick upserts for this window.
    engine
        .world
        .intent
        .intent_desired
        .insert(WindowId("w1".to_owned()), None);
    let after = accepted(
        &mut engine,
        &report(
            3,
            survivor_screens,
            survivor_windows,
            None,
            None,
            Vec::new(),
        ),
    );
    let row = after
        .intent_desired
        .iter()
        .find(|row| row.win.0 == "w1")
        .expect("displaced clear must not publish a delete for w1");
    assert_eq!(
        row.data.as_ref().and_then(|data| data.home.clone()),
        Some(boot_home),
        "stored origin home survives the intent clear while displaced"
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
    // record arriving in a later ingest clears it. A missing-display
    // stored home rides its displaced row - never the seed.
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
    assert_ne!(
        member_home(&engine, "w1").workspace.0,
        ring[0],
        "missing-display stored home rides its displaced row, never the seed"
    );
    assert!(
        entry_for_serial(&engine, "serial-b").is_some(),
        "synthetic displaced entry created for the missing panel"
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
fn ledger_counts_paired_intent_and_home_lanes_once() {
    // One stored record split across the intent and home lanes is one
    // ledger charge per window, not one per lane.
    let mut engine = engine_with_caps(caps_level());
    let win = WindowId("w1".to_owned());
    engine
        .world
        .intent
        .pending_intent
        .insert(win.clone(), IntentData::new(Some(true), None));
    engine.world.intent.pending_homes.insert(
        win.clone(),
        IntentHome {
            ordinal: 0,
            manufacturer: Some("Acme".to_owned()),
            model: Some("PanelOne".to_owned()),
            serial: Some("serial-a".to_owned()),
            connector: Some("DP-1".to_owned()),
        },
    );
    engine
        .world
        .intent
        .pending_seeds
        .insert(WindowId("w2".to_owned()), 0);
    assert_eq!(
        engine.world.intent.ledger_used(),
        2,
        "paired intent+home lanes count once; the seed window counts once"
    );
}

#[test]
fn stored_home_conflict_across_reports_marks_conflict_and_drops_pending() {
    // A held (unadmitted) newcomer first stored with home H1 and then
    // reported with a different home H2: the second home conflicts
    // like a conflicting float/sticky import - conflict mark, pending
    // state dropped - instead of silently overwriting H1.
    let mut engine = engine_with_caps(caps_level());
    let held_with_home = |seq: u64, home: IntentData| {
        let mut held_report = report(
            seq,
            vec![screen("out-a", 0, panel_a())],
            Vec::new(),
            None,
            None,
            vec![stored_record("w1", &home)],
        );
        held_report.held_windows = vec![HeldWindowRow {
            window: WindowId("w1".to_owned()),
            ordinal: 0,
            output: Some(OutputId("out-a".to_owned())),
            has_native_workspace: false,
            diagnostic: None,
            kind: RowDiagnosticKind::InvalidFact,
        }];
        held_report
    };
    let _first = accepted(&mut engine, &held_with_home(1, home_only(1, &panel_a())));
    assert_eq!(
        engine
            .world
            .intent
            .pending_homes
            .get(&WindowId("w1".to_owned()))
            .map(|home| home.ordinal),
        Some(1),
        "first stored home is pending while held"
    );
    let _second = accepted(&mut engine, &held_with_home(2, home_only(0, &panel_a())));
    assert!(
        engine
            .world
            .intent
            .intent_conflicts
            .contains(&WindowId("w1".to_owned())),
        "conflicting stored home across reports marks a conflict"
    );
    assert!(
        !engine
            .world
            .intent
            .pending_homes
            .contains_key(&WindowId("w1".to_owned())),
        "conflicting home drops the pending home"
    );
    assert!(
        !engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("w1".to_owned())),
        "conflicting home drops the cached saved prior"
    );
}

#[test]
fn stored_home_ingest_respects_intent_ledger_cap() {
    // With the joint ledger full, a further stored home is not
    // admitted past the cap (and the fail-closed latch trips).
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            Vec::new(),
            None,
            None,
            Vec::new(),
        ),
    );
    for i in 0..crate::world_report::MAX_INTENT_RECORDS {
        engine.world.intent.pending_intent.insert(
            WindowId(format!("win-fill-{i:05}")),
            IntentData::new(Some(false), None),
        );
    }
    let mut held_report = report(
        2,
        vec![screen("out-a", 0, panel_a())],
        Vec::new(),
        None,
        None,
        vec![stored_record("w1", &home_only(0, &panel_a()))],
    );
    held_report.held_windows = vec![HeldWindowRow {
        window: WindowId("w1".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    held_report.inventory_complete = false;
    let _reply = accepted(&mut engine, &held_report);
    assert!(
        !engine
            .world
            .intent
            .pending_homes
            .contains_key(&WindowId("w1".to_owned())),
        "stored home past the ledger cap is not stored"
    );
    assert!(
        engine.world.intent.ledger_used() <= crate::world_report::MAX_INTENT_RECORDS,
        "ledger never exceeds the cap: {}",
        engine.world.intent.ledger_used()
    );
    assert!(
        engine.world.intent.sticky_saved_incomplete,
        "cap drop latches fail-closed"
    );
}

fn held_w1_report(seq: u64, records: Vec<IntentRecord>) -> WorldReportV4 {
    let mut held_report = report(
        seq,
        vec![screen("out-a", 0, panel_a())],
        Vec::new(),
        None,
        None,
        records,
    );
    held_report.held_windows = vec![HeldWindowRow {
        window: WindowId("w1".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    held_report
}

fn reply_row<'a>(
    reply: &'a crate::world_report::WorldReplyV4,
    window: &str,
) -> &'a crate::world_report::IntentDesire {
    reply
        .intent_desired
        .iter()
        .find(|row| row.win.0 == window)
        .unwrap_or_else(|| panic!("reply carries a {window} intent row"))
}

#[test]
fn feedback_home_only_published_row_roundtrip_keeps_home() {
    // B1: the reply's own intent row for a held newcomer must carry
    // the pending home; feeding that row back as the next stored
    // record (adapter durable verbatim) must not lose or conflict it.
    let mut engine = engine_with_caps(caps_level());
    let first = accepted(
        &mut engine,
        &held_w1_report(1, vec![stored_record("w1", &home_only(1, &panel_a()))]),
    );
    let row_data = reply_row(&first, "w1")
        .data
        .clone()
        .expect("held newcomer publishes a saved row");
    assert_eq!(
        row_data.home.as_ref().map(|home| home.ordinal),
        Some(1),
        "published row carries the pending home, never home-free"
    );
    let second = accepted(
        &mut engine,
        &held_w1_report(2, vec![stored_record("w1", &row_data)]),
    );
    let win = WindowId("w1".to_owned());
    assert_eq!(
        engine
            .world
            .intent
            .pending_homes
            .get(&win)
            .map(|home| home.ordinal),
        Some(1),
        "feedback row keeps the pending home"
    );
    assert!(
        !engine.world.intent.intent_conflicts.contains(&win),
        "feedback row is not a conflict"
    );
    assert_eq!(
        reply_row(&second, "w1")
            .data
            .as_ref()
            .and_then(|data| data.home.as_ref())
            .map(|home| home.ordinal),
        Some(1),
        "second reply still publishes the home"
    );
}

#[test]
fn feedback_float_and_home_published_row_roundtrip_keeps_both() {
    // B1 float-carrying variant: the feedback loop must not drop
    // float intent or the home when the reply's own row comes back.
    let mut engine = engine_with_caps(caps_level());
    let float_home = IntentData::new(Some(true), None).with_home(IntentHome {
        ordinal: 1,
        manufacturer: Some("Acme".to_owned()),
        model: Some("PanelOne".to_owned()),
        serial: Some("serial-a".to_owned()),
        connector: Some("DP-1".to_owned()),
    });
    let first = accepted(
        &mut engine,
        &held_w1_report(1, vec![stored_record("w1", &float_home)]),
    );
    let row_data = reply_row(&first, "w1")
        .data
        .clone()
        .expect("held newcomer publishes a saved row");
    assert_eq!(row_data.float, Some(true), "published row carries float");
    assert_eq!(
        row_data.home.as_ref().map(|home| home.ordinal),
        Some(1),
        "published row carries the pending home"
    );
    let second = accepted(
        &mut engine,
        &held_w1_report(2, vec![stored_record("w1", &row_data)]),
    );
    let win = WindowId("w1".to_owned());
    assert_eq!(
        engine
            .world
            .intent
            .pending_intent
            .get(&win)
            .and_then(|data| data.float),
        Some(true),
        "feedback row keeps pending float intent"
    );
    assert_eq!(
        engine
            .world
            .intent
            .pending_homes
            .get(&win)
            .map(|home| home.ordinal),
        Some(1),
        "feedback row keeps the pending home"
    );
    assert!(
        !engine.world.intent.intent_conflicts.contains(&win),
        "feedback row is not a conflict"
    );
    let second_data = reply_row(&second, "w1")
        .data
        .clone()
        .expect("second reply keeps the saved row");
    assert_eq!(second_data.float, Some(true), "second reply keeps float");
    assert_eq!(
        second_data.home.as_ref().map(|home| home.ordinal),
        Some(1),
        "second reply keeps the home"
    );
}

#[test]
fn present_home_free_record_keeps_first_home_and_float() {
    // B1 poisoned-store variant: a present-but-home-free record (the
    // shape pre-fix core itself published) is not a conflict and
    // drops nothing; the kept home is re-attached at publication.
    let mut engine = engine_with_caps(caps_level());
    let float_home = IntentData::new(Some(true), None).with_home(IntentHome {
        ordinal: 1,
        manufacturer: Some("Acme".to_owned()),
        model: Some("PanelOne".to_owned()),
        serial: Some("serial-a".to_owned()),
        connector: Some("DP-1".to_owned()),
    });
    let _first = accepted(
        &mut engine,
        &held_w1_report(1, vec![stored_record("w1", &float_home)]),
    );
    let second = accepted(
        &mut engine,
        &held_w1_report(
            2,
            vec![stored_record("w1", &IntentData::new(Some(true), None))],
        ),
    );
    let win = WindowId("w1".to_owned());
    assert_eq!(
        engine
            .world
            .intent
            .pending_homes
            .get(&win)
            .map(|home| home.ordinal),
        Some(1),
        "home-free record keeps the first pending home"
    );
    assert_eq!(
        engine
            .world
            .intent
            .pending_intent
            .get(&win)
            .and_then(|data| data.float),
        Some(true),
        "home-free record keeps pending float intent"
    );
    assert!(
        !engine.world.intent.intent_conflicts.contains(&win),
        "home-free record is not a conflict"
    );
    assert_eq!(
        reply_row(&second, "w1")
            .data
            .as_ref()
            .and_then(|data| data.home.as_ref())
            .map(|home| home.ordinal),
        Some(1),
        "publication re-attaches the kept home"
    );
}

#[test]
fn home_free_record_after_prepare_keeps_prepared_home() {
    // B1 after-prepare variant: a fact-carrying held newcomer whose
    // home the prepare pass already resolved keeps both the pending
    // and prepared home when a home-free record lands.
    let mut engine = engine_with_caps(caps_level());
    let float_home = IntentData::new(Some(true), None).with_home(IntentHome {
        ordinal: 1,
        manufacturer: Some("Acme".to_owned()),
        model: Some("PanelOne".to_owned()),
        serial: Some("serial-a".to_owned()),
        connector: Some("DP-1".to_owned()),
    });
    // Seed the post-prepare state directly (pending home plus its
    // resolved prepared domain, as the prepare pass leaves them for
    // a newcomer whose placement deferred): no organic report shape
    // holds that state across reports, since prepare and placement
    // otherwise run in the same pass.
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            Vec::new(),
            None,
            None,
            Vec::new(),
        ),
    );
    let ring = ring_ids(&boot, "out-a");
    let win = WindowId("w1".to_owned());
    engine
        .world
        .intent
        .pending_homes
        .insert(win.clone(), float_home.home.clone().expect("seed home"));
    let prepared = domain_key("out-a", &ring[0]);
    engine
        .world
        .intent
        .prepared_homes
        .insert(win.clone(), prepared.clone());
    let mut second_report = held_w1_report(
        2,
        vec![stored_record("w1", &IntentData::new(Some(true), None))],
    );
    second_report.inventory_complete = false;
    let _second = accepted(&mut engine, &second_report);
    assert_eq!(
        engine
            .world
            .intent
            .pending_homes
            .get(&win)
            .map(|home| home.ordinal),
        Some(1),
        "home-free record after prepare keeps the pending home"
    );
    assert_eq!(
        engine.world.intent.prepared_homes.get(&win),
        Some(&prepared),
        "home-free record after prepare keeps the prepared home"
    );
    assert!(
        !engine.world.intent.intent_conflicts.contains(&win),
        "home-free record after prepare is not a conflict"
    );
}

#[test]
fn home_conflict_at_ledger_cap_latches_incomplete() {
    // At the ledger cap a conflicting second home still drops the
    // pending state fail-closed: no conflict mark past the cap and
    // the incomplete latch stands.
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            Vec::new(),
            None,
            None,
            Vec::new(),
        ),
    );
    for i in 0..crate::world_report::MAX_INTENT_RECORDS {
        engine.world.intent.pending_intent.insert(
            WindowId(format!("win-fill-{i:05}")),
            IntentData::new(Some(false), None),
        );
    }
    engine.world.intent.pending_homes.insert(
        WindowId("w1".to_owned()),
        IntentHome {
            ordinal: 1,
            manufacturer: Some("Acme".to_owned()),
            model: Some("PanelOne".to_owned()),
            serial: Some("serial-a".to_owned()),
            connector: Some("DP-1".to_owned()),
        },
    );
    let mut held_report = held_w1_report(2, vec![stored_record("w1", &home_only(0, &panel_a()))]);
    held_report.inventory_complete = false;
    let _reply = accepted(&mut engine, &held_report);
    let win = WindowId("w1".to_owned());
    assert!(
        !engine.world.intent.pending_homes.contains_key(&win),
        "conflicting home drops pending state at the cap"
    );
    assert!(
        !engine.world.intent.intent_conflicts.contains(&win),
        "no conflict mark past the ledger cap"
    );
    assert!(
        engine.world.intent.sticky_saved_incomplete,
        "cap conflict latches incomplete fail-closed"
    );
}

#[test]
fn pending_seed_ingest_respects_intent_ledger_cap() {
    // With the joint ledger full, a derived home seed for a window
    // with no stored intent is not stored past the cap.
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            Vec::new(),
            None,
            None,
            Vec::new(),
        ),
    );
    for i in 0..crate::world_report::MAX_INTENT_RECORDS {
        engine.world.intent.pending_intent.insert(
            WindowId(format!("win-fill-{i:05}")),
            IntentData::new(Some(false), None),
        );
    }
    let mut seeded_report = report(
        2,
        vec![screen("out-a", 0, panel_a())],
        vec![held_seeded("w1", "out-a", 0, 1)],
        None,
        None,
        Vec::new(),
    );
    seeded_report.inventory_complete = false;
    let _reply = accepted(&mut engine, &seeded_report);
    assert!(
        !engine
            .world
            .intent
            .pending_seeds
            .contains_key(&WindowId("w1".to_owned())),
        "seed past the ledger cap is not stored"
    );
    assert!(
        engine.world.intent.ledger_used() <= crate::world_report::MAX_INTENT_RECORDS,
        "ledger never exceeds the cap: {}",
        engine.world.intent.ledger_used()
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

fn panel_gone() -> OutputIdentity {
    identity("Acme", "PanelGone", "serial-gone", "DP-7")
}

fn panel_c() -> OutputIdentity {
    identity("Acme", "PanelThree", "serial-c", "DP-3")
}

fn panel_d() -> OutputIdentity {
    identity("Acme", "PanelFour", "serial-d", "DP-4")
}

fn emitted_home(reply: &crate::world_report::WorldReplyV4, win: &str) -> Option<IntentHome> {
    reply
        .intent_desired
        .iter()
        .find(|row| row.win.0 == win)
        .and_then(|row| row.data.as_ref())
        .and_then(|data| data.home.clone())
}

fn emitted_data(reply: &crate::world_report::WorldReplyV4, win: &str) -> Option<IntentData> {
    reply
        .intent_desired
        .iter()
        .find(|row| row.win.0 == win)
        .and_then(|row| row.data.clone())
}

fn intent_bytes(reply: &crate::world_report::WorldReplyV4, win: &str) -> Option<String> {
    emitted_data(reply, win).map(|data| encode_intent_data(&data))
}

fn member_position(engine: &WorldEngine, win: &str, output: &str) -> usize {
    let home = member_home(engine, win);
    assert_eq!(home.output.0, output, "{win} output");
    engine
        .world
        .workspace
        .mapping
        .get(output)
        .expect("output ring")
        .iter()
        .position(|id| id == &home.workspace.0)
        .unwrap_or_else(|| panic!("{win} workspace not in {output} ring"))
}

/// Displaced entry whose origin panel carries `serial`, if any.
fn entry_for_serial(
    engine: &WorldEngine,
    serial: &str,
) -> Option<(String, crate::workspace_scope::DisplacedEntry)> {
    engine
        .world
        .workspace
        .displaced
        .iter()
        .find(|(_, entry)| entry.origin_identity.serial.as_deref() == Some(serial))
        .map(|(key, entry)| (key.clone(), entry.clone()))
}

fn send_command(win: &str, output: &str, workspace: String) -> WorldCommand {
    WorldCommand::Send {
        window: WindowSubject::Window(WindowId(win.to_owned())),
        target_output: OutputId(output.to_owned()),
        target_workspace: WorkspaceId(workspace),
        follow: false,
    }
}

fn float_command(win: &str) -> WorldCommand {
    WorldCommand::Operation(crate::boundary::CoreCommand::ToggleFloat {
        window: WindowSubject::Window(WindowId(win.to_owned())),
        float_rect: None,
    })
}

fn sticky_command(win: &str, value: bool) -> WorldCommand {
    WorldCommand::SetSticky {
        window: WindowSubject::Window(WindowId(win.to_owned())),
        value,
    }
}

#[test]
fn missing_home_rides_displaced_row_and_reclaims_on_return() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    let ring_a = ring_ids(&boot, "out-a");
    let home = member_home(&engine, "w1");
    assert_eq!(home.output.0, "out-a");
    assert_ne!(
        home.workspace.0, ring_a[0],
        "homed on its displaced row, not the survivor view"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&ring_a[0]),
        "survivor view unchanged"
    );
    let (_, entry) = entry_for_serial(&engine, "serial-gone").expect("synthetic entry");
    assert_eq!(entry.dest, "out-a");
    assert!(entry.owned.contains(&home.workspace.0));
    let kept = emitted_home(&boot, "w1").expect("stored home kept");
    assert_eq!(kept.ordinal, 1);
    assert_eq!(kept.serial.as_deref(), Some("serial-gone"));
    assert_eq!(kept.connector.as_deref(), Some("DP-7"));

    let again = accepted(
        &mut engine,
        &report(
            2,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(again.state_revision, boot.state_revision + 1);
    assert_eq!(intent_bytes(&again, "w1"), intent_bytes(&boot, "w1"));
    assert_eq!(member_home(&engine, "w1"), home, "still on the guest row");

    // Panel returns on a new handle and connector; tuple lane matches.
    // Fact still on the survivor, so the return flight path runs.
    let returned = identity("Acme", "PanelGone", "serial-gone", "DP-9");
    let back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, returned),
            ],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_none());
    let position = member_position(&engine, "w1", "out-gone");
    let home = emitted_home(&back, "w1").expect("home emitted after reclaim");
    assert_eq!(home.ordinal as usize, position);
    assert_eq!(home.serial.as_deref(), Some("serial-gone"));
    assert_eq!(home.connector.as_deref(), Some("DP-9"));
}

/// Finding 3: a returning display whose displaced origin owned no
/// workspaces (riders only) reclaims nothing, so it must still
/// bootstrap: exactly the displays that own nothing skip the mint,
/// never the other way round. Without the owned filter the return
/// ends with an empty ring and no view.
#[test]
fn returning_display_with_no_owned_workspaces_bootstraps() {
    let panel_c = identity("Acme", "PanelThree", "serial-c", "DP-3");
    let mut engine = engine_with_caps(caps_level());
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-b", 800, panel_b()),
                screen("out-c", 1600, panel_c.clone()),
            ],
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-b", 800),
                fact("w3", "out-c", 1600),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    // Disconnect out-a: its units ride on out-b.
    accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-b", 800, panel_b()),
                screen("out-c", 1600, panel_c.clone()),
            ],
            vec![
                fact("w1", "out-b", 800),
                fact("w2", "out-b", 900),
                fact("w3", "out-c", 1600),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    let (a0, dest_a) = {
        let entry = engine
            .world
            .workspace
            .displaced
            .get("out-a")
            .expect("out-a displaced");
        (
            entry.owned.first().cloned().expect("out-a owns a unit"),
            entry.dest.clone(),
        )
    };
    assert_eq!(dest_a, "out-b", "out-a displaces onto out-b");
    // Close w2 (complete departure) and show the rider on out-b, so
    // out-b's own empty workspaces prune over the next reports:
    // out-b's ring then holds only out-a-owned riders.
    for seq in [3u64, 4] {
        accepted(
            &mut engine,
            &report(
                seq,
                vec![
                    screen("out-b", 800, panel_b()),
                    screen("out-c", 1600, panel_c.clone()),
                ],
                vec![fact("w1", "out-b", 800), fact("w3", "out-c", 1600)],
                Some(seq),
                Some(WorldCommand::SelectWorkspace {
                    output: OutputId("out-b".to_owned()),
                    workspace: WorkspaceId(a0.clone()),
                }),
                Vec::new(),
            ),
        );
    }
    {
        let ring_b = engine
            .world
            .workspace
            .mapping
            .get("out-b")
            .expect("out-b ring");
        let owned_a = engine
            .world
            .workspace
            .displaced
            .get("out-a")
            .expect("out-a displaced")
            .owned
            .clone();
        assert!(
            ring_b.iter().all(|id| owned_a.contains(id)),
            "out-b ring holds only out-a-owned riders ({ring_b:?} vs owned {owned_a:?})"
        );
    }
    // Disconnect out-b: it hosts only out-a's riders, so the real
    // displacement records an origin that owns nothing.
    accepted(
        &mut engine,
        &report(
            5,
            vec![screen("out-c", 1600, panel_c.clone())],
            vec![fact("w1", "out-c", 1600), fact("w3", "out-c", 1700)],
            None,
            None,
            Vec::new(),
        ),
    );
    let entry_b = engine
        .world
        .workspace
        .displaced
        .get("out-b")
        .expect("out-b displaced");
    assert!(
        entry_b.owned.is_empty(),
        "chain displacement leaves out-b owning nothing: {entry_b:?}"
    );
    assert!(
        entry_b.workspaces.contains(&a0),
        "out-b entry hosts the rider: {entry_b:?}"
    );
    // Return under a renamed handle carrying out-b's identity, on
    // an incomplete screen row: the synthetic lifecycle skips
    // incomplete outputs too, so only the pre-bootstrap can give
    // the returning display a ring and a view.
    let mut returned = screen("out-b2", 800, panel_b());
    returned.complete = false;
    let back = accepted(
        &mut engine,
        &report(
            6,
            vec![screen("out-c", 1600, panel_c.clone()), returned],
            vec![fact("w1", "out-c", 1600), fact("w3", "out-c", 1700)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        !ring_ids(&back, "out-b2").is_empty(),
        "returning display with no owned workspaces bootstraps a ring: {:?}",
        back.workspaces
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>()
    );
    let view = back
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-b2")
        .and_then(|row| row.logical_view.clone());
    assert!(
        view.is_some(),
        "returning display bootstraps a view, never none"
    );
}

/// Two indistinguishable panels: out-a owns its units, out-b is
/// riders-only (its ring hosts only out-x's units, via chain
/// displacement), both displaced with the identical dup identity.
/// When one dup panel returns, the reclaim scan sees the sibling
/// ambiguity and holds, so the returning display must bootstrap
/// like a fresh display. Pre-filtering the bootstrap match to
/// owned origins hid the sibling, matched uniquely, skipped the
/// mint, and left the returning display with an empty ring and
/// no view.
#[test]
fn identical_returning_panel_with_riders_sibling_bootstraps() {
    let panel_dup = identity("Acme", "PanelDup", "serial-dup", "DP-1");
    let panel_x = identity("Acme", "PanelX", "serial-x", "DP-9");
    let panel_c = identity("Acme", "PanelThree", "serial-c", "DP-3");
    let mut engine = engine_with_caps(caps_level());
    // Boot out-x, out-b (dup), out-a (dup), out-c.
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                screen("out-x", 0, panel_x.clone()),
                screen("out-b", 800, panel_dup.clone()),
                screen("out-a", 1600, panel_dup.clone()),
                screen("out-c", 2400, panel_c.clone()),
            ],
            vec![
                fact("wx", "out-x", 0),
                fact("wb", "out-b", 800),
                fact("wa", "out-a", 1600),
                fact("wc", "out-c", 2400),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    // Disconnect out-x onto out-b (nearest survivor).
    accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-b", 800, panel_dup.clone()),
                screen("out-a", 1600, panel_dup.clone()),
                screen("out-c", 2400, panel_c.clone()),
            ],
            vec![
                fact("wx", "out-b", 800),
                fact("wb", "out-b", 900),
                fact("wa", "out-a", 1600),
                fact("wc", "out-c", 2400),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    let (x0, dest_x) = {
        let entry = engine
            .world
            .workspace
            .displaced
            .get("out-x")
            .expect("out-x displaced");
        (
            entry.owned.first().cloned().expect("out-x owns a unit"),
            entry.dest.clone(),
        )
    };
    assert_eq!(dest_x, "out-b", "out-x displaces onto out-b");
    // Prune out-b's own workspaces: close wb, show the rider.
    for seq in [3u64, 4] {
        accepted(
            &mut engine,
            &report(
                seq,
                vec![
                    screen("out-b", 800, panel_dup.clone()),
                    screen("out-a", 1600, panel_dup.clone()),
                    screen("out-c", 2400, panel_c.clone()),
                ],
                vec![
                    fact("wx", "out-b", 800),
                    fact("wa", "out-a", 1600),
                    fact("wc", "out-c", 2400),
                ],
                Some(seq),
                Some(WorldCommand::SelectWorkspace {
                    output: OutputId("out-b".to_owned()),
                    workspace: WorkspaceId(x0.clone()),
                }),
                Vec::new(),
            ),
        );
    }
    {
        let ring_b = engine
            .world
            .workspace
            .mapping
            .get("out-b")
            .expect("out-b ring");
        let owned_x = engine
            .world
            .workspace
            .displaced
            .get("out-x")
            .expect("out-x displaced")
            .owned
            .clone();
        assert!(
            ring_b.iter().all(|id| owned_x.contains(id)),
            "out-b ring holds only out-x-owned riders ({ring_b:?} vs owned {owned_x:?})"
        );
    }
    // Disconnect out-b: riders-only origin with the dup identity
    // (snapshot contested by out-a's identical live panel, which
    // only blocks out-b's own reclaim lanes).
    accepted(
        &mut engine,
        &report(
            5,
            vec![
                screen("out-a", 1600, panel_dup.clone()),
                screen("out-c", 2400, panel_c.clone()),
            ],
            vec![
                fact("wx", "out-a", 1600),
                fact("wa", "out-a", 1700),
                fact("wc", "out-c", 2400),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    let entry_b = engine
        .world
        .workspace
        .displaced
        .get("out-b")
        .expect("out-b displaced");
    assert!(
        entry_b.owned.is_empty() && entry_b.origin_identity == panel_dup,
        "out-b is the identical riders-only sibling: {entry_b:?}"
    );
    // out-b's panel returns with an unreadable identity: no lane
    // matches its dup origin, so its entry stays displaced while
    // its fact now reads unknown for later snapshots.
    accepted(
        &mut engine,
        &report(
            6,
            vec![
                screen("out-b", 800, OutputIdentity::unknown()),
                screen("out-a", 1600, panel_dup.clone()),
                screen("out-c", 2400, panel_c.clone()),
            ],
            vec![
                fact("wx", "out-a", 1600),
                fact("wb", "out-b", 800),
                fact("wa", "out-a", 1700),
                fact("wc", "out-c", 2400),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "unknown-identity return does not reclaim out-b"
    );
    // Disconnect out-a: snapshot sees out-b unknown, so out-a is
    // uncontested; it owns its units and displaces onto out-b.
    accepted(
        &mut engine,
        &report(
            7,
            vec![
                screen("out-b", 800, OutputIdentity::unknown()),
                screen("out-c", 2400, panel_c.clone()),
            ],
            vec![
                fact("wx", "out-b", 800),
                fact("wb", "out-b", 900),
                fact("wa", "out-b", 1000),
                fact("wc", "out-c", 2400),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    let entry_a = engine
        .world
        .workspace
        .displaced
        .get("out-a")
        .expect("out-a displaced");
    assert!(
        !entry_a.owned.is_empty()
            && !entry_a.origin_tuple_contested
            && !entry_a.origin_connector_contested,
        "out-a owns units and is uncontested: {entry_a:?}"
    );
    // A dup panel returns under a renamed handle on an incomplete
    // screen row (synthetic lifecycle skips it, so only the
    // pre-bootstrap can give it a ring and view).
    let mut returned = screen("out-a2", 1600, panel_dup.clone());
    returned.complete = false;
    let back = accepted(
        &mut engine,
        &report(
            8,
            vec![
                screen("out-b", 800, OutputIdentity::unknown()),
                screen("out-c", 2400, panel_c.clone()),
                returned,
            ],
            vec![
                fact("wx", "out-b", 800),
                fact("wb", "out-b", 900),
                fact("wa", "out-b", 1000),
                fact("wc", "out-c", 2400),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-a"),
        "ambiguous return holds the reclaim (out-a still displaced)"
    );
    assert!(
        !ring_ids(&back, "out-a2").is_empty(),
        "ambiguous identical return bootstraps a ring: {:?}",
        back.workspaces
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>()
    );
    let view = back
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a2")
        .and_then(|row| row.logical_view.clone());
    assert!(
        view.is_some(),
        "ambiguous identical return bootstraps a view"
    );
}

#[test]
fn missing_home_survives_second_fresh_start() {
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let mut first = engine_with_caps(caps_level());
    let boot1 = accepted(
        &mut first,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    let records: Vec<IntentRecord> = boot1
        .intent_desired
        .iter()
        .filter_map(|row| {
            row.data.as_ref().map(|data| IntentRecord {
                win: row.win.clone(),
                data: encode_intent_data(data),
            })
        })
        .collect();

    let mut second = engine_with_caps(caps_level());
    let boot2 = accepted(
        &mut second,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            records,
        ),
    );
    assert!(
        entry_for_serial(&second, "serial-gone").is_some(),
        "entry recreated fresh"
    );
    assert_ne!(
        member_home(&second, "w1").workspace.0,
        ring_ids(&boot2, "out-a")[0],
        "homed on the guest row again, not the view"
    );
    assert_eq!(
        intent_bytes(&boot2, "w1"),
        intent_bytes(&boot1, "w1"),
        "second fresh start preserves the stored record bytes"
    );

    let back2 = accepted(
        &mut second,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-gone", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        emitted_home(&back2, "w1").map(|home| home.ordinal),
        Some(member_position(&second, "w1", "out-gone") as u32)
    );
    assert_eq!(
        emitted_home(&back2, "w1").and_then(|h| h.serial),
        Some("serial-gone".to_owned())
    );
}

#[test]
fn same_serial_saved_under_two_connectors_shares_one_entry() {
    let mut engine = engine_with_caps(caps_level());
    let alt_connector = identity("Acme", "PanelGone", "serial-gone", "DP-9");
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)],
            None,
            None,
            vec![
                stored_record("w1", &home_only(0, &panel_gone())),
                stored_record("w2", &home_only(1, &alt_connector)),
            ],
        ),
    );
    let matching: Vec<_> = engine
        .world
        .workspace
        .displaced
        .values()
        .filter(|entry| entry.origin_identity.serial.as_deref() == Some("serial-gone"))
        .collect();
    assert_eq!(matching.len(), 1, "one entry for one physical panel");
    assert_eq!(matching[0].owned.len(), 2, "rows for both ordinals");
    assert_ne!(
        member_home(&engine, "w1").workspace,
        member_home(&engine, "w2").workspace
    );

    let back = accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen(
                    "out-gone",
                    800,
                    identity("Acme", "PanelGone", "serial-gone", "DP-3"),
                ),
            ],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-gone");
    assert_eq!(member_home(&engine, "w2").output.0, "out-gone");
    assert!(
        member_position(&engine, "w1", "out-gone") < member_position(&engine, "w2", "out-gone")
    );
    assert_eq!(
        emitted_home(&back, "w2").and_then(|h| h.serial),
        Some("serial-gone".to_owned())
    );
}

#[test]
fn focused_newcomer_on_guest_row_keeps_survivor_view() {
    // Boot report with a survivor bootstrapped in the same report and
    // the newcomer focused (report() focuses the first fact): the view
    // must not jump to the displaced row; the window is hidden there,
    // exactly as a focused restored home away from the view on a
    // present display behaves.
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_gone()))],
        ),
    );
    let ring_a = ring_ids(&boot, "out-a");
    let home = member_home(&engine, "w1");
    assert_ne!(home.workspace.0, ring_a[0], "on the guest row");
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&ring_a[0]),
        "survivor view did not jump to the displaced row"
    );
    let row = boot
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .expect("w1 row");
    assert_eq!(
        row.visibility.map(|t| t.shown),
        Some(false),
        "focused guest-row window hidden away from view"
    );
    assert!(
        boot.focus_request.is_none(),
        "no focus request for the hidden guest-row window: {:?}",
        boot.focus_request
    );
}

#[test]
fn user_send_to_survivor_view_row_drops_origin_home() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    let ring_a = ring_ids(&boot, "out-a");
    let view_row = engine.world.workspace.views["out-a"].clone();
    assert_eq!(view_row, ring_a[0]);
    let sent = accepted(
        &mut engine,
        &report(
            2,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            Some(2),
            Some(send_command("w1", "out-a", view_row)),
            Vec::new(),
        ),
    );
    let home = emitted_home(&sent, "w1").expect("survivor home emitted after send");
    assert_eq!(home.serial.as_deref(), Some("serial-a"));
    assert_eq!(
        home.ordinal as usize,
        member_position(&engine, "w1", "out-a")
    );

    let back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1").output.0,
        "out-a",
        "sent window stays"
    );
    assert_eq!(
        emitted_home(&back, "w1").and_then(|h| h.serial),
        Some("serial-a".to_owned())
    );
}

#[test]
fn send_onto_guest_row_follows_back_on_reclaim() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    let (_, entry) = entry_for_serial(&engine, "serial-gone").expect("synthetic entry");
    let guest1 = entry.owned[1].clone();
    assert_eq!(member_home(&engine, "w1").workspace.0, guest1);
    let placed = accepted(
        &mut engine,
        &report(
            2,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            Some(2),
            Some(send_command("w1", "out-a", guest1.clone())),
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").workspace.0, guest1);
    assert_eq!(
        emitted_home(&placed, "w1").and_then(|h| h.serial),
        Some("serial-gone".to_owned()),
        "origin home kept while on the guest row"
    );

    let back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        guest1,
        "send followed back"
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-gone");
    assert_eq!(
        emitted_home(&back, "w1").map(|h| h.ordinal),
        Some(member_position(&engine, "w1", "out-gone") as u32)
    );
}

#[test]
fn modal_dialog_follows_guest_root_and_reclaims() {
    let mut dialog = fact("w2", "out-a", 100);
    dialog.transient = Some(true);
    dialog.modal = Some(true);
    dialog.owner = Some(WindowId("w1".to_owned()));
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0), dialog.clone()],
            None,
            None,
            vec![
                stored_record("w1", &home_only(0, &panel_gone())),
                stored_record("w2", &home_only(3, &panel_gone())),
            ],
        ),
    );
    assert_eq!(member_home(&engine, "w2"), member_home(&engine, "w1"));
    assert_eq!(
        member_home(&engine, "w1").output.0,
        "out-a",
        "root on the guest row hosted on the survivor"
    );
    let back = accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-a", 0), dialog],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w2"),
        member_home(&engine, "w1"),
        "rider rode back"
    );
    assert_eq!(
        emitted_home(&back, "w1").and_then(|h| h.serial),
        Some("serial-gone".to_owned())
    );
    assert_eq!(
        emitted_home(&back, "w1").map(|h| h.ordinal),
        Some(member_position(&engine, "w1", "out-gone") as u32)
    );
}

#[test]
fn sticky_and_modal_newcomers_create_no_entry() {
    // Sticky newcomer: no entry, stored home consumed.
    let mut sticky_fact = fact("w1", "out-a", 0);
    sticky_fact.sticky = Some(true);
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![sticky_fact],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_none());
    assert!(engine.world.intent.pending_homes.is_empty());

    // Modal newcomer under a plain root: follows the root, no entry.
    let mut dialog = fact("w2", "out-a", 100);
    dialog.transient = Some(true);
    dialog.modal = Some(true);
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
            vec![stored_record("w2", &home_only(2, &panel_gone()))],
        ),
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_none());
    assert_eq!(
        member_home(&engine, "w2"),
        member_home(&engine, "w1"),
        "dialog follows its plain root"
    );
}

#[test]
fn external_sticky_stays_on_survivor_after_return_and_unstick() {
    let caps = HostCapabilities {
        window_suppression: true,
        level_triggered_visibility: true,
        maximize: true,
        native_sticky: true,
        ..Default::default()
    };
    let mut engine = engine_with_caps(caps);
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_gone()))],
        ),
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_some());
    let mut sticky_fact = fact("w1", "out-a", 0);
    sticky_fact.sticky = Some(true);
    let _stuck = accepted(
        &mut engine,
        &report(
            2,
            screens_a.clone(),
            vec![sticky_fact.clone()],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        entry_for_serial(&engine, "serial-gone").is_some(),
        "external sticky flip keeps the entry"
    );
    let both = vec![
        screen("out-a", 0, panel_a()),
        screen("out-gone", 800, panel_gone()),
    ];
    let _returned = accepted(
        &mut engine,
        &report(3, both.clone(), vec![sticky_fact], None, None, Vec::new()),
    );
    // Sticky members are skipped by the return rekey; the entry is
    // consumed by the return regardless (ordinary displaced rules).
    assert!(
        entry_for_serial(&engine, "serial-gone").is_none(),
        "return consumed the entry while sticky"
    );
    assert_eq!(
        member_home(&engine, "w1").output.0,
        "out-a",
        "sticky never rides back"
    );
    let _unstuck = accepted(
        &mut engine,
        &report(
            4,
            both,
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    // Observed: the unstick report prunes the sticky member (its
    // dangling guest home never rekeyed); it does not surface on the
    // returned display afterwards. Ordinary displaced sticky handling
    // shares this path.
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("w1".to_owned())),
        "sticky member does not reappear on the returned display after unstick"
    );
}

#[test]
fn sticky_command_stays_on_survivor_on_return() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_gone()))],
        ),
    );
    let stuck = accepted(
        &mut engine,
        &report(
            2,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            Some(2),
            Some(sticky_command("w1", true)),
            Vec::new(),
        ),
    );
    assert_eq!(
        emitted_home(&stuck, "w1"),
        None,
        "no home emitted while sticky"
    );
    let back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-a");
    assert_eq!(
        emitted_home(&back, "w1"),
        None,
        "still sticky: no home emitted"
    );
    let unstuck = accepted(
        &mut engine,
        &report(
            4,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-a", 0)],
            Some(4),
            Some(sticky_command("w1", false)),
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1").output.0,
        "out-a",
        "stays on the survivor"
    );
    assert_eq!(
        emitted_home(&unstuck, "w1").and_then(|h| h.serial),
        Some("serial-a".to_owned())
    );
}

#[test]
fn close_on_guest_row_leaves_no_window_on_return() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)],
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_gone()))],
        ),
    );
    let mut closing = report(
        2,
        screens_a.clone(),
        vec![fact("w2", "out-a", 100)],
        None,
        None,
        Vec::new(),
    );
    closing.closed = vec![WindowId("w1".to_owned())];
    let _closed = accepted(&mut engine, &closing);
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("w1".to_owned()))
    );
    let back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w2", "out-a", 100)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("w1".to_owned())),
        "closed window does not resurrect on return"
    );
    assert_eq!(emitted_home(&back, "w1"), None);
}

#[test]
fn minimise_keeps_guest_home_and_reclaims() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_gone()))],
        ),
    );
    let guest = member_home(&engine, "w1");
    let mut minimized = fact("w1", "out-a", 0);
    minimized.minimized = Some(true);
    let _mini = accepted(
        &mut engine,
        &report(
            2,
            screens_a.clone(),
            vec![minimized.clone()],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1"),
        guest,
        "minimise keeps the guest home"
    );
    let back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![minimized],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-gone");
    assert_eq!(
        emitted_home(&back, "w1").and_then(|h| h.serial),
        Some("serial-gone".to_owned())
    );
}

fn records_of(reply: &crate::world_report::WorldReplyV4) -> Vec<IntentRecord> {
    reply
        .intent_desired
        .iter()
        .filter_map(|row| {
            row.data.as_ref().map(|data| IntentRecord {
                win: row.win.clone(),
                data: encode_intent_data(data),
            })
        })
        .collect()
}

#[test]
fn float_toggle_while_missing_preserves_through_fresh_start() {
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    let toggled = accepted(
        &mut engine,
        &report(
            2,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            Some(2),
            Some(float_command("w1")),
            Vec::new(),
        ),
    );
    let kept = emitted_home(&toggled, "w1").expect("home kept after float toggle");
    assert_eq!(kept.serial.as_deref(), Some("serial-gone"));
    assert_eq!(kept.ordinal, 1);
    let records = records_of(&toggled);

    let mut second = engine_with_caps(caps_level());
    let boot2 = accepted(
        &mut second,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            records,
        ),
    );
    assert!(
        entry_for_serial(&second, "serial-gone").is_some(),
        "entry recreated fresh after float toggle"
    );
    assert_eq!(
        emitted_home(&boot2, "w1").and_then(|h| h.serial),
        Some("serial-gone".to_owned())
    );

    let back2 = accepted(
        &mut second,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-gone", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        emitted_home(&back2, "w1").map(|home| home.ordinal),
        Some(member_position(&second, "w1", "out-gone") as u32)
    );
}

#[test]
fn float_toggle_while_ordinarily_displaced_preserves_through_fresh_start() {
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-b", 800)],
            None,
            None,
            vec![stored_record("w2", &home_only(1, &panel_b()))],
        ),
    );
    let _unplugged = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(entry_for_serial(&engine, "serial-b").is_some());
    let toggled = accepted(
        &mut engine,
        &report(
            3,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            Some(3),
            Some(float_command("w2")),
            Vec::new(),
        ),
    );
    let kept = emitted_home(&toggled, "w2").expect("home kept after float toggle");
    assert_eq!(kept.serial.as_deref(), Some("serial-b"));
    assert_eq!(kept.ordinal, 1);
    let records = records_of(&toggled);

    let mut second = engine_with_caps(caps_level());
    let boot2 = accepted(
        &mut second,
        &report(
            1,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            records,
        ),
    );
    assert!(
        entry_for_serial(&second, "serial-b").is_some(),
        "entry recreated fresh after ordinary float toggle"
    );
    assert_eq!(
        emitted_home(&boot2, "w2").and_then(|h| h.serial),
        Some("serial-b".to_owned())
    );

    let back2 = accepted(
        &mut second,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-b", 800, panel_b()),
            ],
            vec![fact("w1", "out-a", 0), fact("w2", "out-b", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        emitted_home(&back2, "w2").map(|home| home.ordinal),
        Some(member_position(&second, "w2", "out-b") as u32)
    );
}

fn any_transfer_for(reply: &crate::world_report::WorldReplyV4, win: &str) -> bool {
    reply
        .transfers
        .iter()
        .any(|transfer| format!("{:?}", transfer.kind).contains(&format!("\"{win}\"")))
}

#[test]
fn directional_move_in_flight_reclaims_and_lands_on_origin() {
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            two_windows(),
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_gone()))],
        ),
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_some());
    let fallback = member_home(&engine, "w1");
    let moved = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            two_windows(),
            Some(2),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("w1".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::GroupWithNeighbor,
            }),
            Vec::new(),
        ),
    );
    assert!(
        any_transfer_for(&moved, "w1"),
        "pair move minted a window flight: {:?}",
        moved.transfers
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_some());

    let three = vec![
        screen("out-a", 0, panel_a()),
        screen("out-b", 800, panel_b()),
        screen("out-gone", 1600, panel_gone()),
    ];
    let _returned = accepted(
        &mut engine,
        &report(3, three.clone(), two_windows(), None, None, Vec::new()),
    );
    // Observed: reclaim fires over the outstanding flight through the
    // shared displaced gate (the flight target workspace moves with
    // the entry, so the landing stays coherent); no flight-hold gate
    // exists on this path for ordinary displacement either.
    assert_eq!(member_home(&engine, "w1").output.0, "out-gone");
    assert_eq!(member_home(&engine, "w1").workspace, fallback.workspace);
    assert!(entry_for_serial(&engine, "serial-gone").is_none());

    let _landed = accepted(
        &mut engine,
        &report(
            4,
            three.clone(),
            vec![fact("w1", "out-b", 800), fact("w2", "out-b", 900)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-b");
    assert!(
        entry_for_serial(&engine, "serial-gone").is_none(),
        "landed flight drops the kept home"
    );

    let _still = accepted(
        &mut engine,
        &report(
            5,
            three,
            vec![fact("w1", "out-b", 800), fact("w2", "out-b", 900)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1").output.0,
        "out-b",
        "landed move never reclaims afterwards"
    );
}

#[test]
fn admitted_while_real_displaced_extends_entry_and_co_reclaims() {
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-b", 800)],
            None,
            None,
            vec![stored_record("w2", &home_only(1, &panel_b()))],
        ),
    );
    let _unplugged = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    let (_, before) = entry_for_serial(&engine, "serial-b").expect("real entry");
    let late = accepted(
        &mut engine,
        &report(
            3,
            vec![screen("out-a", 0, panel_a())],
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-a", 800),
                fact("w3", "out-a", 900),
            ],
            None,
            None,
            vec![stored_record("w3", &home_only(3, &panel_b()))],
        ),
    );
    let (_, after) = entry_for_serial(&engine, "serial-b").expect("entry extended");
    assert!(
        after.owned.len() > before.owned.len(),
        "late admission extended the real entry: {before:?} -> {after:?}"
    );
    assert_eq!(
        emitted_home(&late, "w3").and_then(|h| h.serial),
        Some("serial-b".to_owned())
    );

    let _back = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-a", 800),
                fact("w3", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(entry_for_serial(&engine, "serial-b").is_none());
    assert_eq!(member_home(&engine, "w2").output.0, "out-b");
    assert_eq!(member_home(&engine, "w3").output.0, "out-b");
}

#[test]
fn two_windows_missing_display_return_to_own_ordinals() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            vec![
                stored_record("w1", &home_only(0, &panel_gone())),
                stored_record("w2", &home_only(1, &panel_gone())),
            ],
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    let p1 = member_position(&engine, "w1", "out-gone");
    let p2 = member_position(&engine, "w2", "out-gone");
    assert_ne!(p1, p2, "windows land on distinct rows");
    assert_eq!(
        emitted_home(&back, "w1").map(|h| h.ordinal),
        Some(p1 as u32)
    );
    assert_eq!(
        emitted_home(&back, "w2").map(|h| h.ordinal),
        Some(p2 as u32)
    );
    assert_eq!(
        emitted_home(&back, "w2").and_then(|h| h.serial),
        Some("serial-gone".to_owned())
    );
}

#[test]
fn different_display_same_connector_does_not_claim() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    let impostor = identity("OtherMaker", "OtherPanel", "serial-other", "DP-7");
    let _other = accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-x", 800, impostor),
            ],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        entry_for_serial(&engine, "serial-gone").is_some(),
        "same connector, different display: no claim"
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-a");
}

#[test]
fn return_leave_return_restores_twice() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let both = vec![
        screen("out-a", 0, panel_a()),
        screen("out-gone", 800, panel_gone()),
    ];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    for seq in [2u64, 4] {
        let _back = accepted(
            &mut engine,
            &report(
                seq,
                both.clone(),
                vec![fact("w1", "out-a", 0)],
                None,
                None,
                Vec::new(),
            ),
        );
        assert_eq!(
            member_home(&engine, "w1").output.0,
            "out-gone",
            "seq {seq} return"
        );
        assert!(entry_for_serial(&engine, "serial-gone").is_none());
        let _left = accepted(
            &mut engine,
            &report(
                seq + 1,
                screens_a.clone(),
                vec![fact("w1", "out-a", 0)],
                None,
                None,
                Vec::new(),
            ),
        );
        assert_eq!(
            member_home(&engine, "w1").output.0,
            "out-a",
            "seq {} leave",
            seq + 1
        );
    }
}

#[test]
fn some_user_moved_others_not_on_return() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            vec![
                stored_record("w1", &home_only(0, &panel_gone())),
                stored_record("w2", &home_only(1, &panel_gone())),
            ],
        ),
    );
    let view_a = ring_ids(&boot, "out-a")[0].clone();
    let _sent = accepted(
        &mut engine,
        &report(
            2,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            Some(2),
            Some(send_command("w1", "out-a", view_a)),
            Vec::new(),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1").output.0,
        "out-a",
        "user-moved stays"
    );
    assert_eq!(
        member_home(&engine, "w2").output.0,
        "out-gone",
        "other reclaims"
    );
    assert_eq!(
        emitted_home(&back, "w1").and_then(|h| h.serial),
        Some("serial-a".to_owned()),
        "user-moved stores the survivor home"
    );
    assert_eq!(
        emitted_home(&back, "w2").and_then(|h| h.serial),
        Some("serial-gone".to_owned())
    );
}

#[test]
fn ambiguous_present_display_is_not_missing_and_overwrites() {
    let mut engine = engine_with_caps(caps_level());
    // Same maker/model as the stored home, no serial: present but
    // ambiguous, so today fallback applies and the survivor-side home
    // is overwritten (no synthetic entry).
    let ambiguous = OutputIdentity {
        serial: None,
        ..identity("Acme", "PanelGone", "serial-gone", "DP-7")
    };
    let reply = accepted(
        &mut engine,
        &report(
            1,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-x", 800, ambiguous),
            ],
            vec![fact("w1", "out-x", 800)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    assert!(
        entry_for_serial(&engine, "serial-gone").is_none(),
        "ambiguous present display creates no entry"
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-x");
    assert_ne!(
        emitted_home(&reply, "w1").and_then(|h| h.serial),
        Some("serial-gone".to_owned()),
        "stored home overwritten by the present-display fallback"
    );
}

#[test]
fn missing_then_ambiguous_holds_then_reclaims() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    let ambiguous = OutputIdentity {
        serial: None,
        ..identity("Acme", "PanelGone", "serial-gone", "DP-9")
    };
    let _amb = accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-x", 800, ambiguous),
            ],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        entry_for_serial(&engine, "serial-gone").is_some(),
        "ambiguous return holds the entry"
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-a");
    let back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_none());
    assert_eq!(member_home(&engine, "w1").output.0, "out-gone");
    assert_eq!(
        emitted_home(&back, "w1").and_then(|h| h.serial),
        Some("serial-gone".to_owned())
    );
}

#[test]
fn ungated_host_never_creates_entry() {
    let mut engine = engine_with_caps(caps_plain());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let reply = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    assert!(
        engine.world.workspace.displaced.is_empty(),
        "no entry without levelTriggeredVisibility"
    );
    assert!(
        emitted_home(&reply, "w1").is_none_or(|home| home.serial.as_deref() != Some("serial-gone")),
        "no missing-display home synced ungated: {:?}",
        reply.intent_desired
    );
    let ring_a = ring_ids(&reply, "out-a");
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        ring_a[0],
        "today fallback: survivor view"
    );
}

#[test]
fn fallback_survivor_unplugs_while_missing_then_home_returns() {
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-b", 800)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_some());
    let dest = member_home(&engine, "w1").output.0;
    assert_ne!(dest, "out-gone");
    // The fallback survivor unplugs while the home is still missing.
    let remaining = if dest == "out-a" { "out-b" } else { "out-a" };
    let remaining_x = if remaining == "out-a" { 0 } else { 800 };
    let _unplugged = accepted(
        &mut engine,
        &report(
            2,
            vec![screen(
                remaining,
                remaining_x,
                if remaining == "out-a" {
                    panel_a()
                } else {
                    panel_b()
                },
            )],
            vec![
                fact("w1", remaining, remaining_x),
                fact("w2", remaining, remaining_x + 100),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_ne!(
        member_home(&engine, "w1").output.0,
        "out-gone",
        "still displaced while home missing"
    );
    let _back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-b", 800, panel_b()),
                screen("out-gone", 1600, panel_gone()),
            ],
            vec![
                fact("w1", remaining, remaining_x),
                fact("w2", remaining, remaining_x + 100),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1").output.0,
        "out-gone",
        "home reclaim fires after survivor unplug"
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_none());
}

#[test]
fn fallback_unplug_and_return_then_home_returns() {
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-b", 800)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    let dest = member_home(&engine, "w1").output.0;
    let other = if dest == "out-a" { "out-b" } else { "out-a" };
    let other_x = if other == "out-a" { 0 } else { 800 };
    let other_panel = if other == "out-a" {
        panel_a()
    } else {
        panel_b()
    };
    let _unplugged = accepted(
        &mut engine,
        &report(
            2,
            vec![screen(other, other_x, other_panel.clone())],
            vec![fact("w1", other, other_x), fact("w2", other, other_x + 100)],
            None,
            None,
            Vec::new(),
        ),
    );
    let _returned = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            vec![fact("w1", other, other_x), fact("w2", other, other_x + 100)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_ne!(member_home(&engine, "w1").output.0, "out-gone");
    let back = accepted(
        &mut engine,
        &report(
            4,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-b", 800, panel_b()),
                screen("out-gone", 1600, panel_gone()),
            ],
            vec![fact("w1", other, other_x), fact("w2", other, other_x + 100)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-gone");
    assert_eq!(
        emitted_home(&back, "w1").map(|h| h.ordinal),
        Some(member_position(&engine, "w1", "out-gone") as u32)
    );
}

#[test]
fn two_missing_displays_both_return() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            vec![
                stored_record("w1", &home_only(1, &panel_gone())),
                stored_record("w2", &home_only(0, &panel_c())),
            ],
        ),
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_some());
    assert!(entry_for_serial(&engine, "serial-c").is_some());
    let back = accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
                screen("out-c", 1600, panel_c()),
            ],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-gone");
    assert_eq!(member_home(&engine, "w2").output.0, "out-c");
    assert_eq!(
        emitted_home(&back, "w1").and_then(|h| h.serial),
        Some("serial-gone".to_owned())
    );
    assert_eq!(
        emitted_home(&back, "w2").and_then(|h| h.serial),
        Some("serial-c".to_owned())
    );
}

#[test]
fn same_model_different_serials_both_return() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let other = identity("Acme", "PanelGone", "serial-other", "DP-8");
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            vec![
                stored_record("w1", &home_only(1, &panel_gone())),
                stored_record("w2", &home_only(0, &other)),
            ],
        ),
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_some());
    assert!(entry_for_serial(&engine, "serial-other").is_some());
    let _back = accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
                screen(
                    "out-other",
                    1600,
                    identity("Acme", "PanelGone", "serial-other", "DP-8"),
                ),
            ],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-gone");
    assert_eq!(member_home(&engine, "w2").output.0, "out-other");
}

#[test]
fn same_report_real_and_synthetic_returns() {
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-b", 800),
                fact("w3", "out-a", 100),
            ],
            None,
            None,
            vec![stored_record("w3", &home_only(1, &panel_gone()))],
        ),
    );
    assert!(entry_for_serial(&engine, "serial-gone").is_some());
    let _unplugged = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-a", 0, panel_a())],
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-a", 800),
                fact("w3", "out-a", 100),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(entry_for_serial(&engine, "serial-b").is_some());
    assert!(entry_for_serial(&engine, "serial-gone").is_some());
    let _both = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-b", 800, panel_b()),
                screen("out-gone", 1600, panel_gone()),
            ],
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-a", 800),
                fact("w3", "out-a", 100),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(entry_for_serial(&engine, "serial-b").is_none());
    assert!(entry_for_serial(&engine, "serial-gone").is_none());
    assert_eq!(member_home(&engine, "w2").output.0, "out-b");
    assert_eq!(member_home(&engine, "w3").output.0, "out-gone");
}

#[test]
fn late_admission_lower_ordinal_joins_synthetic_entry() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(2, &panel_gone()))],
        ),
    );
    let (_, entry) = entry_for_serial(&engine, "serial-gone").expect("entry");
    let late = accepted(
        &mut engine,
        &report(
            2,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            vec![stored_record("w2", &home_only(0, &panel_gone()))],
        ),
    );
    assert_eq!(member_home(&engine, "w2").workspace.0, entry.owned[0]);
    assert_eq!(
        emitted_home(&late, "w2").and_then(|h| h.serial),
        Some("serial-gone".to_owned())
    );
    let back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-gone");
    assert_eq!(member_home(&engine, "w2").output.0, "out-gone");
    assert_eq!(
        emitted_home(&back, "w2").map(|h| h.ordinal),
        Some(member_position(&engine, "w2", "out-gone") as u32)
    );
}

#[test]
fn unusable_identity_and_overcap_ordinal_keep_view_fallback() {
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let blank = OutputIdentity {
        manufacturer: None,
        model: None,
        serial: None,
        connector: None,
    };
    let reply = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 800)],
            None,
            None,
            vec![
                stored_record("w1", &home_only(0, &blank)),
                stored_record("w2", &home_only(2000, &panel_gone())),
            ],
        ),
    );
    assert!(
        entry_for_serial(&engine, "serial-gone").is_none(),
        "overcap ordinal creates no entry"
    );
    let ring_a = ring_ids(&reply, "out-a");
    assert_eq!(
        member_home(&engine, "w1").workspace.0,
        ring_a[0],
        "unusable: view"
    );
    assert_eq!(
        member_home(&engine, "w2").workspace.0,
        ring_a[0],
        "overcap: view"
    );
}

#[test]
fn unreadable_first_fact_survives_to_reclaim() {
    // F2 probe: the first fact cannot be read (no rect), so homing is
    // deferred; the kept home must still reclaim when a readable fact
    // and the display arrive together.
    let mut engine = engine_with_caps(caps_level());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let mut unreadable = fact("w1", "out-a", 0);
    unreadable.rect = None;
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![unreadable],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-gone", 800)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").output.0, "out-gone");
    assert_eq!(
        emitted_home(&back, "w1").map(|h| h.ordinal),
        Some(member_position(&engine, "w1", "out-gone") as u32)
    );
}

#[test]
fn primary_only_host_never_creates_entry() {
    // A real PrimaryOnly host is host-owned; the closed invariant
    // (level_triggered_visibility_valid) forbids level-triggered
    // visibility there, so the synthetic branch's first gate rules it
    // out before any static-survivor question arises.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_selector_scope: crate::connection::NativeSelectorScope::PrimaryOnly,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String("per-output-local".to_owned()),
        )],
    )
    .expect("generation");
    assert!(!engine.connection.level_triggered_visibility());
    let screens_a = vec![screen("out-a", 0, panel_a())];
    let reply = accepted(
        &mut engine,
        &report(
            1,
            screens_a.clone(),
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            vec![stored_record("w1", &home_only(1, &panel_gone()))],
        ),
    );
    assert!(
        entry_for_serial(&engine, "serial-gone").is_none(),
        "no synthetic entry on a host-owned PrimaryOnly host"
    );
    let _ = reply;
    let _back = accepted(
        &mut engine,
        &report(
            2,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-gone", 800, panel_gone()),
            ],
            vec![fact("w1", "out-a", 0)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        entry_for_serial(&engine, "serial-gone").is_none(),
        "no reclaim without an entry"
    );
    assert_ne!(
        engine
            .world
            .workspace
            .members
            .get(&WindowId("w1".to_owned()))
            .map(|state| state.home.output.0.as_str()),
        Some("out-gone"),
        "member never reclaimed to the returned display"
    );
}

#[test]
fn ordinary_return_sole_member_nonlast_row_survives_policy_flight() {
    // Bug 1 repro: ordinary unplug. out-b present at start with w2 sole
    // on row0 and w3 sole on row1; unplug out-b; return out-b while the
    // facts are still observed on the survivor (policy flights minted).
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-b", 800),
                fact("w3", "out-b", 900),
            ],
            None,
            None,
            vec![
                stored_record("w2", &home_only(0, &panel_b())),
                stored_record("w3", &home_only(1, &panel_b())),
            ],
        ),
    );
    let ring_b_boot = ring_ids(&boot, "out-b");
    let home2 = member_home(&engine, "w2");
    let home3 = member_home(&engine, "w3");
    assert_eq!(home2.output.0, "out-b");
    assert_eq!(home3.output.0, "out-b");
    assert_ne!(
        home2.workspace.0, home3.workspace.0,
        "distinct rows: {ring_b_boot:?}"
    );

    let _unplugged = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-a", 0, panel_a())],
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-a", 800),
                fact("w3", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        entry_for_serial(&engine, "serial-b").is_some(),
        "displaced entry exists"
    );
    assert_eq!(member_home(&engine, "w2").output.0, "out-a");
    assert_eq!(member_home(&engine, "w2").workspace.0, home2.workspace.0);
    assert_eq!(member_home(&engine, "w3").workspace.0, home3.workspace.0);

    let back = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-a", 800),
                fact("w3", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    let ring_b_back = ring_ids(&back, "out-b");
    let member2 = engine
        .world
        .workspace
        .members
        .get(&WindowId("w2".to_owned()))
        .cloned();
    let member3 = engine
        .world
        .workspace
        .members
        .get(&WindowId("w3".to_owned()))
        .cloned();
    assert!(
        ring_b_back.iter().any(|id| id == &home2.workspace.0),
        "return report keeps sole-member nonlast row0 {} on out-b ring {ring_b_back:?} (boot {ring_b_boot:?}); transfers={:?} members w2={member2:?} w3={member3:?}",
        home2.workspace.0,
        back.transfers
    );
    assert_eq!(
        member_home(&engine, "w2"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: home2.workspace.clone()
        },
        "w2 home survives return report; ring_b={ring_b_back:?} transfers={:?}",
        back.transfers
    );
    assert_eq!(
        member_home(&engine, "w3"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: home3.workspace.clone()
        },
    );

    // Next report, facts still on survivor: member must not be evicted
    // and re-admitted as a newcomer losing its home.
    let _still = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-a", 800),
                fact("w3", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w2"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: home2.workspace.clone()
        },
        "w2 home survives next report"
    );

    // Arrival on origin settles home.
    let landed = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-b", 800),
                fact("w3", "out-b", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w2"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: home2.workspace.clone()
        },
    );
    assert_eq!(
        emitted_home(&landed, "w2").map(|h| h.ordinal),
        Some(member_position(&engine, "w2", "out-b") as u32)
    );
}

#[test]
fn cross_entry_send_sole_member_on_returning_nonlast_row_survives() {
    // Bug 1 repro (Reviewer probe PB4j): two synthetic entries from
    // restored homes share the survivor. The focused window is sent
    // onto the second entry's first owned row; that row's original
    // window then closes, leaving the sent window sole member on a
    // non-trailing owned row. When the second entry's display returns
    // while the window is still factually on the survivor (return scan
    // mints a fresh policy flight), the row must survive with its
    // member homed.
    let mut engine = engine_with_caps(caps_level());
    let a = screen("out-a", 0, panel_a());
    let b = screen("out-b", 800, panel_b());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            vec![a.clone(), b.clone()],
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-a", 100),
                fact("w3", "out-a", 200),
            ],
            None,
            None,
            vec![
                stored_record("w1", &home_only(0, &panel_gone())),
                stored_record("w2", &home_only(1, &panel_c())),
                stored_record("w3", &home_only(0, &panel_c())),
            ],
        ),
    );
    let entry_c = entry_for_serial(&engine, "serial-c").expect("entry C").1;
    assert_eq!(entry_c.workspaces.len(), 2, "entry C owns two rows");
    let c_first = entry_c.workspaces[0].clone();
    let c_second = entry_c.workspaces[1].clone();
    assert_eq!(member_home(&engine, "w3").workspace.0, c_first);
    assert_eq!(member_home(&engine, "w2").workspace.0, c_second);

    // w3 closes: C's first row empties.
    let _r2 = accepted(
        &mut engine,
        &report(
            2,
            vec![a.clone(), b.clone()],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("w3".to_owned()))
    );

    // Focused w1 is sent onto C's first owned row (same report home).
    let _r3 = accepted(
        &mut engine,
        &report(
            3,
            vec![a.clone(), b.clone()],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)],
            Some(3),
            Some(WorldCommand::Send {
                window: WindowSubject::Window(WindowId("w1".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(c_first.clone()),
                follow: false,
            }),
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(c_first.clone())
        },
        "focused send lands w1 sole on C first row immediately"
    );
    let _r4 = accepted(
        &mut engine,
        &report(
            4,
            vec![a.clone(), b.clone()],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(member_home(&engine, "w1").workspace.0, c_first);

    // X's display returns alone; w1 stays homed via C.
    let gone = screen("out-gone", 1600, panel_gone());
    let _r5 = accepted(
        &mut engine,
        &report(
            5,
            vec![a.clone(), b.clone(), gone],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        entry_for_serial(&engine, "serial-gone").is_none(),
        "X reclaimed alone"
    );
    assert_eq!(member_home(&engine, "w1").workspace.0, c_first);

    // C returns while w1 is still factually on the survivor: the
    // return scan mints a policy flight for w1 (fact not on origin).
    let c_screen = screen("out-c", 2400, panel_c());
    let back = accepted(
        &mut engine,
        &report(
            6,
            vec![a, b, screen("out-gone", 1600, panel_gone()), c_screen],
            vec![fact("w1", "out-a", 0), fact("w2", "out-a", 100)],
            None,
            None,
            Vec::new(),
        ),
    );
    let ring_c = ring_ids(&back, "out-c");
    assert!(
        ring_c.iter().any(|id| id == &c_first),
        "returning non-trailing row {c_first} kept on out-c ring {ring_c:?}"
    );
    assert_eq!(
        member_home(&engine, "w1"),
        DomainKey {
            output: OutputId("out-c".to_owned()),
            workspace: WorkspaceId(c_first.clone())
        },
        "sole member home survives C return"
    );
    assert_eq!(
        member_home(&engine, "w2"),
        DomainKey {
            output: OutputId("out-c".to_owned()),
            workspace: WorkspaceId(c_second.clone())
        },
        "trailing-row member home survives C return"
    );
}

fn edge_screens() -> Vec<ScreenReport> {
    vec![
        screen("out-a", 0, panel_a()),
        screen("out-b", 800, panel_b()),
        screen("out-c", 1600, panel_c()),
        screen("out-d", 2400, panel_d()),
    ]
}

fn edge_screens_no_d() -> Vec<ScreenReport> {
    vec![
        screen("out-a", 0, panel_a()),
        screen("out-b", 800, panel_b()),
        screen("out-c", 1600, panel_c()),
    ]
}

/// Ordinary boot on A/B/C/D, then unplug the edge display D: w2/w3
/// displace onto C (their nearest survivor, still touching B).
fn boot_edge_displaced() -> (WorldEngine, String, String) {
    let mut engine = engine_with_caps(caps_level());
    let _boot = accepted(
        &mut engine,
        &report(
            1,
            edge_screens(),
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-d", 2400),
                fact("w3", "out-d", 2500),
            ],
            None,
            None,
            vec![
                stored_record("w2", &home_only(0, &panel_d())),
                stored_record("w3", &home_only(1, &panel_d())),
            ],
        ),
    );
    let row0 = member_home(&engine, "w2").workspace.0;
    let row1 = member_home(&engine, "w3").workspace.0;
    assert_eq!(member_home(&engine, "w2").output.0, "out-d");
    assert_ne!(row0, row1);
    let _gone = accepted(
        &mut engine,
        &report(
            2,
            edge_screens_no_d(),
            vec![
                fact("w1", "out-a", 0),
                fact("w2", "out-c", 1600),
                fact("w3", "out-c", 1700),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        entry_for_serial(&engine, "serial-d")
            .expect("entry D")
            .1
            .dest,
        "out-c",
        "D displaces onto nearest survivor C"
    );
    (engine, row0, row1)
}

fn displaced_c_facts() -> Vec<WindowFact> {
    vec![
        fact("w1", "out-a", 0),
        fact("w2", "out-c", 1600),
        fact("w3", "out-c", 1700),
    ]
}

fn has_pullback(reply: &crate::world_report::WorldReplyV4, window: &str) -> bool {
    reply.transfers.iter().any(|t| {
        t.operation_id.starts_with("op-hp")
            && matches!(&t.kind, crate::world_report::TransferKind::Window(w) if w.0 == window)
    })
}

#[test]
fn ordinary_edge_move_out_in_flight_at_return_lands_on_target() {
    let (mut engine, row0, _row1) = boot_edge_displaced();
    let moved = accepted(
        &mut engine,
        &report(
            3,
            edge_screens_no_d(),
            displaced_c_facts(),
            Some(10),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("w2".to_owned())),
                direction: crate::directional::Direction::Left,
                same_axis: crate::directional::SameAxisMove::GroupWithNeighbor,
            }),
            Vec::new(),
        ),
    );
    assert!(
        any_transfer_for(&moved, "w2"),
        "move flight minted: {:?}",
        moved.transfers
    );

    // D returns while the move to B is still in flight.
    let back = accepted(
        &mut engine,
        &report(
            4,
            edge_screens(),
            displaced_c_facts(),
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        ring_ids(&back, "out-d").iter().any(|id| id == &row0),
        "mover row survives return report: {:?}",
        ring_ids(&back, "out-d")
    );
    assert_eq!(
        member_home(&engine, "w2"),
        DomainKey {
            output: OutputId("out-d".to_owned()),
            workspace: WorkspaceId(row0.clone())
        },
        "mover survives return report at its source row"
    );
    assert!(
        !has_pullback(&back, "w2"),
        "no pull-back at return: {:?}",
        back.transfers
    );

    // Soak with the fact still on C: flight stays live toward B.
    let soak = accepted(
        &mut engine,
        &report(
            5,
            edge_screens(),
            displaced_c_facts(),
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        any_transfer_for(&soak, "w2"),
        "flight still live in soak: {:?}",
        soak.transfers
    );
    assert!(
        !has_pullback(&soak, "w2"),
        "no pull-back in soak: {:?}",
        soak.transfers
    );

    // Landing observed on B: the window stays where sent and the
    // flight retires.
    let landed_facts = vec![
        fact("w1", "out-a", 0),
        fact("w2", "out-b", 800),
        fact("w3", "out-c", 1700),
    ];
    let _landed = accepted(
        &mut engine,
        &report(
            6,
            edge_screens(),
            landed_facts.clone(),
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w2").output.0,
        "out-b",
        "landed move stays sent"
    );
    let still = accepted(
        &mut engine,
        &report(7, edge_screens(), landed_facts, None, None, Vec::new()),
    );
    assert_eq!(member_home(&engine, "w2").output.0, "out-b");
    assert!(
        !any_transfer_for(&still, "w2"),
        "flight retired after landing: {:?}",
        still.transfers
    );
}

#[test]
fn ordinary_edge_send_out_in_flight_at_return_lands_on_target() {
    let (mut engine, row0, _row1) = boot_edge_displaced();
    // The send mover must be the observed focus (facts[0]) to issue.
    let mut send_facts = displaced_c_facts();
    send_facts.swap(0, 2);
    let sent = accepted(
        &mut engine,
        &report(
            3,
            edge_screens_no_d(),
            send_facts,
            Some(11),
            Some(WorldCommand::SendDirectional {
                window: WindowSubject::Window(WindowId("w3".to_owned())),
                direction: crate::directional::Direction::Left,
                follow: false,
            }),
            Vec::new(),
        ),
    );
    assert!(
        any_transfer_for(&sent, "w3"),
        "send flight minted: {:?}",
        sent.transfers
    );
    assert_eq!(
        member_home(&engine, "w3").output.0,
        "out-b",
        "send commits target at mint"
    );

    let back = accepted(
        &mut engine,
        &report(
            4,
            edge_screens(),
            displaced_c_facts(),
            None,
            None,
            Vec::new(),
        ),
    );
    // The sender's own row is empty once committed away and may trim;
    // the resident sibling row (fresh policy flight) survives.
    assert!(
        ring_ids(&back, "out-d").iter().any(|id| id == &row0),
        "resident row survives return report: {:?}",
        ring_ids(&back, "out-d")
    );
    assert_eq!(
        member_home(&engine, "w3").output.0,
        "out-b",
        "send stays committed at return"
    );
    assert!(
        !has_pullback(&back, "w3"),
        "no pull-back at return: {:?}",
        back.transfers
    );

    let soak = accepted(
        &mut engine,
        &report(
            5,
            edge_screens(),
            displaced_c_facts(),
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        any_transfer_for(&soak, "w3"),
        "flight still live in soak: {:?}",
        soak.transfers
    );

    let landed_facts = vec![
        fact("w1", "out-a", 0),
        fact("w2", "out-c", 1600),
        fact("w3", "out-b", 900),
    ];
    let _landed = accepted(
        &mut engine,
        &report(
            6,
            edge_screens(),
            landed_facts.clone(),
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w3").output.0,
        "out-b",
        "landed send stays sent"
    );
    let still = accepted(
        &mut engine,
        &report(7, edge_screens(), landed_facts, None, None, Vec::new()),
    );
    assert_eq!(member_home(&engine, "w3").output.0, "out-b");
    assert!(
        !any_transfer_for(&still, "w3"),
        "flight retired after landing: {:?}",
        still.transfers
    );
}

#[test]
fn native_drag_waiting_window_on_synthetic_entry_treated_as_user_move() {
    // Synthetic entry: panel_gone is missing at start, so w1 waits on
    // its restored row hosted by out-a. Dragging it to out-b's view
    // (observed fact on out-b) is a user move: when panel_gone
    // returns, w1 must stay where dragged and store the new home.
    // The ordinary twin (panel present at boot, then unplugged) must
    // end in exactly the same state relative to its drag target.
    let mut engine = engine_with_caps(caps_level());
    let boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("w1", "out-a", 0), fact("w2", "out-b", 800)],
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_gone()))],
        ),
    );
    let view_b = ring_ids(&boot, "out-b")[0].clone();
    assert!(
        entry_for_serial(&engine, "serial-gone").is_some(),
        "synthetic entry exists"
    );
    assert_eq!(
        member_home(&engine, "w1").output.0,
        "out-a",
        "waiting on survivor host"
    );
    let dragged_facts = vec![fact("w1", "out-b", 800), fact("w2", "out-b", 900)];
    let _dragged = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            dragged_facts.clone(),
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(view_b.clone())
        },
        "drag adopts the target view as the new home"
    );
    let back = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, panel_a()),
                screen("out-b", 800, panel_b()),
                screen("out-gone", 1600, panel_gone()),
            ],
            dragged_facts,
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(view_b.clone())
        },
        "dragged window not pulled back on return"
    );
    assert!(
        !has_pullback(&back, "w1"),
        "no pull-back flight: {:?}",
        back.transfers
    );
    assert_eq!(
        emitted_home(&back, "w1").and_then(|h| h.serial),
        Some("serial-b".to_owned()),
        "new home stored"
    );

    // Ordinary twin: panel_gone present at boot, unplugged onto out-b,
    // dragged to out-a's view, then returned.
    let mut ordinary = engine_with_caps(caps_level());
    let three = vec![
        screen("out-a", 0, panel_a()),
        screen("out-b", 800, panel_b()),
        screen("out-gone", 1600, panel_gone()),
    ];
    let oboot = accepted(
        &mut ordinary,
        &report(
            1,
            three.clone(),
            vec![fact("w1", "out-gone", 1600), fact("w2", "out-b", 800)],
            None,
            None,
            vec![stored_record("w1", &home_only(0, &panel_gone()))],
        ),
    );
    let view_a = ring_ids(&oboot, "out-a")[0].clone();
    assert_eq!(member_home(&ordinary, "w1").output.0, "out-gone");
    let gone_facts = vec![fact("w1", "out-b", 800), fact("w2", "out-b", 900)];
    let _unplugged = accepted(
        &mut ordinary,
        &report(2, two_screens(), gone_facts, None, None, Vec::new()),
    );
    assert_eq!(
        entry_for_serial(&ordinary, "serial-gone")
            .expect("entry")
            .1
            .dest,
        "out-b",
        "displaced onto nearest survivor"
    );
    let dragged_a = vec![fact("w1", "out-a", 0), fact("w2", "out-b", 900)];
    let _dragged2 = accepted(
        &mut ordinary,
        &report(3, two_screens(), dragged_a.clone(), None, None, Vec::new()),
    );
    assert_eq!(
        member_home(&ordinary, "w1"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(view_a.clone())
        },
        "ordinary drag adopts the target view"
    );
    let back2 = accepted(
        &mut ordinary,
        &report(4, three, dragged_a, None, None, Vec::new()),
    );
    assert_eq!(
        member_home(&ordinary, "w1"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(view_a.clone())
        },
        "ordinary dragged window not pulled back on return"
    );
    assert!(
        !has_pullback(&back2, "w1"),
        "no pull-back flight: {:?}",
        back2.transfers
    );
    assert_eq!(
        emitted_home(&back2, "w1").and_then(|h| h.serial),
        Some("serial-a".to_owned()),
        "new home stored"
    );
}
fn displayed_view(engine: &WorldEngine, output: &str) -> Option<String> {
    engine.world.workspace.views.get(output).cloned()
}

/// Two-display tiler-owned boot driven until out-a shows its second
/// workspace and out-b shows its second workspace: w1 on a1, w1b on
/// a2 (shown, via its stored home so the row stays occupied), w2 on
/// b1, w2b on b2 (shown). Returns the engine and `(a1, a2, b1, b2)`.
fn boot_two_displays_second_views() -> (WorldEngine, String, String, String, String) {
    let mut engine = engine_with_caps(caps_level());
    let windows = || {
        vec![
            fact("w1", "out-a", 0),
            fact("w1b", "out-a", 50),
            fact("w2", "out-b", 800),
            fact("w2b", "out-b", 900),
        ]
    };
    let boot = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            windows(),
            None,
            None,
            vec![
                stored_record("w1b", &home_only(1, &panel_a())),
                stored_record("w2b", &home_only(1, &panel_b())),
            ],
        ),
    );
    let ring_a = ring_ids(&boot, "out-a");
    let ring_b = ring_ids(&boot, "out-b");
    assert!(ring_a.len() >= 2, "out-a ring plus spare: {ring_a:?}");
    assert!(ring_b.len() >= 2, "out-b ring plus spare: {ring_b:?}");
    let (a1, a2) = (ring_a[0].clone(), ring_a[1].clone());
    let (b1, b2) = (ring_b[0].clone(), ring_b[1].clone());
    assert_eq!(
        member_home(&engine, "w1b").workspace.0,
        a2,
        "w1b homed on a2 from its stored record"
    );
    assert_eq!(
        member_home(&engine, "w2b").workspace.0,
        b2,
        "w2b homed on b2 from its stored record"
    );
    let _sel_a = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            Some(2),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(a2.clone()),
            }),
            Vec::new(),
        ),
    );
    let _sel_b = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            Some(3),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(b2.clone()),
            }),
            Vec::new(),
        ),
    );
    assert_eq!(
        displayed_view(&engine, "out-a").as_deref(),
        Some(a2.as_str()),
        "precondition: out-a shows its second workspace"
    );
    assert_eq!(
        displayed_view(&engine, "out-b").as_deref(),
        Some(b2.as_str()),
        "precondition: out-b shows its second workspace"
    );
    (engine, a1, a2, b1, b2)
}

#[test]
fn tiler_owned_return_restores_survivor_pre_displacement_view() {
    // D1 on a tiler-owned host: out-b unplugs while its focused
    // window w2 is shown on out-a under a policy view, and returns
    // in the very next report (no settle report in between). The
    // survivor must show a2 again, the workspace it showed most
    // recently before the disconnect switch, not its ring head a1.
    let (mut engine, _a1, a2, b1, _b2) = boot_two_displays_second_views();
    let gone = accepted(
        &mut engine,
        &report(
            4,
            vec![screen("out-a", 0, panel_a())],
            vec![
                fact("w2", "out-a", 800),
                fact("w1", "out-a", 0),
                fact("w1b", "out-a", 50),
                fact("w2b", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "out-b displaced at disconnect: {gone:?}"
    );
    assert_eq!(
        displayed_view(&engine, "out-a").as_deref(),
        Some(b1.as_str()),
        "focused displaced workspace shown on the survivor while away"
    );
    assert!(
        ring_ids(&gone, "out-a").iter().any(|id| id == a2.as_str()),
        "a2 stays ringed (occupied by w1b) while displaced: {:?}",
        ring_ids(&gone, "out-a")
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            vec![
                fact("w2", "out-a", 800),
                fact("w1", "out-a", 0),
                fact("w1b", "out-a", 50),
                fact("w2b", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        displayed_view(&engine, "out-a").as_deref(),
        Some(a2.as_str()),
        "survivor shows its pre-displacement workspace again on return: {back:?}"
    );
    assert_eq!(
        displayed_view(&engine, "out-b").as_deref(),
        Some(b1.as_str()),
        "returning display shows the focused window's workspace"
    );
}

#[test]
fn tiler_owned_return_shows_disconnect_time_active_workspace() {
    // D7 on a tiler-owned host: out-b was showing b2 when unplugged
    // and focus stayed on the survivor, so on return out-b shows
    // b2 again, not its first workspace b1.
    let (mut engine, _a1, a2, _b1, b2) = boot_two_displays_second_views();
    let _gone = accepted(
        &mut engine,
        &report(
            4,
            vec![screen("out-a", 0, panel_a())],
            vec![
                fact("w1", "out-a", 0),
                fact("w1b", "out-a", 50),
                fact("w2", "out-a", 800),
                fact("w2b", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "out-b displaced at disconnect"
    );
    assert_eq!(
        displayed_view(&engine, "out-a").as_deref(),
        Some(a2.as_str()),
        "survivor view untouched while focus stayed there"
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            vec![
                fact("w1", "out-a", 0),
                fact("w1b", "out-a", 50),
                fact("w2", "out-a", 800),
                fact("w2b", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        displayed_view(&engine, "out-b").as_deref(),
        Some(b2.as_str()),
        "returning display shows the workspace it showed when unplugged: {back:?}"
    );
    assert_eq!(
        displayed_view(&engine, "out-a").as_deref(),
        Some(a2.as_str()),
        "survivor view unchanged by the return"
    );
}

#[test]
fn tiler_owned_return_focused_workspace_overrides_active() {
    // D7 focused override: out-b was showing b2 when unplugged,
    // but the focused window w2 homes on returning b1, so the
    // returning display shows b1 with focus retained there.
    let (mut engine, _a1, _a2, b1, _b2) = boot_two_displays_second_views();
    let _gone = accepted(
        &mut engine,
        &report(
            4,
            vec![screen("out-a", 0, panel_a())],
            vec![
                fact("w1", "out-a", 0),
                fact("w1b", "out-a", 50),
                fact("w2", "out-a", 800),
                fact("w2b", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            vec![
                fact("w2", "out-a", 800),
                fact("w1", "out-a", 0),
                fact("w1b", "out-a", 50),
                fact("w2b", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        displayed_view(&engine, "out-b").as_deref(),
        Some(b1.as_str()),
        "focused returning workspace wins over the disconnect-time active one: {back:?}"
    );
}

fn minimized_fact(window: &str, output: &str, x: i32) -> WindowFact {
    let mut fact = fact(window, output, x);
    fact.minimized = Some(true);
    fact.host_hidden = Some(true);
    fact.visibility = VisibilityFact {
        visible: Some(false),
        suppression_owned: Some(false),
    };
    fact
}

fn domain_key(output: &str, workspace: &str) -> DomainKey {
    DomainKey {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    }
}

#[test]
fn external_move_then_minimize_prunes_stale_slot_and_send_succeeds() {
    // Item 10 on a non-host-owned (tiler-owned) host: w1 is sent onto
    // a2 (out-a's shown workspace) and minimises there (restore slot
    // on a2, beside w1b's live leaf so the domain stays retained),
    // reappears live on out-b (a confirmed rehome the host-owned
    // prune lane cannot see), then minimises on out-b (rightful slot
    // on b2). The stale a2 slot must be pruned at its source: left in
    // place, the duplicate w1 slots on a2/b2 fail the pair disjoint
    // check (canonical-pair-duplicate-state) when w2b is sent from b2
    // to out-a's shown workspace a2. (An explicit cross-output
    // `Send` cannot reproduce this: it assembles the pair but then
    // refuses cross-output at the scope check, so the final send is
    // directional, the cross-output pair route.)
    // The report helper focuses the first fact, and a send's subject
    // must be the source domain's focused window, so each send report
    // below puts its subject first.
    let (mut engine, _a1, a2, _b1, b2) = boot_two_displays_second_views();
    let others = |w1: WindowFact| {
        vec![
            w1,
            fact("w1b", "out-a", 50),
            fact("w2", "out-b", 800),
            fact("w2b", "out-b", 900),
        ]
    };
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            others(fact("w1", "out-a", 0)),
            Some(4),
            Some(WorldCommand::Send {
                window: WindowSubject::Window(WindowId("w1".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(a2.clone()),
                follow: false,
            }),
            Vec::new(),
        ),
    );
    let _ = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            others(minimized_fact("w1", "out-a", 0)),
            None,
            None,
            Vec::new(),
        ),
    );
    let _ = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            others(fact("w1", "out-b", 1000)),
            None,
            None,
            Vec::new(),
        ),
    );
    let minimized = others(minimized_fact("w1", "out-b", 1000));
    let _ = accepted(
        &mut engine,
        &report(7, two_screens(), minimized.clone(), None, None, Vec::new()),
    );
    let w1 = WindowId("w1".to_owned());
    assert!(
        engine
            .world
            .layout
            .has_minimized_slot(&domain_key("out-b", &b2), &w1),
        "rightful slot on b2 stays"
    );
    assert!(
        !engine
            .world
            .layout
            .has_minimized_slot(&domain_key("out-a", &a2), &w1),
        "stale slot on a2 pruned at source after the confirmed rehome"
    );
    let sent = accepted(
        &mut engine,
        &report(
            8,
            two_screens(),
            vec![
                fact("w2b", "out-b", 900),
                minimized_fact("w1", "out-b", 1000),
                fact("w1b", "out-a", 50),
                fact("w2", "out-b", 800),
            ],
            Some(8),
            Some(WorldCommand::SendDirectional {
                window: WindowSubject::Window(WindowId("w2b".to_owned())),
                direction: crate::directional::Direction::Left,
                follow: false,
            }),
            Vec::new(),
        ),
    );
    assert!(
        sent.transfers.iter().any(|transfer| matches!(
            &transfer.kind,
            crate::world_report::TransferKind::Window(w) if w.0 == "w2b"
        )),
        "directional send between the formerly duplicated domains succeeds: {sent:?}"
    );
}

#[test]
fn minimized_move_into_held_destination_keeps_source_slot() {
    // Item 10 prune guard: w1b (homed on a2 from its stored record,
    // no send flight outstanding to shield adoption) minimises on
    // out-a (restore slot on a2), then the minimized lifetime reads
    // on out-b while out-b's screen is held and no slot exists at
    // the destination. The confirmed rehome prune must not forget
    // the source slot while the destination holds no slot; the slot
    // is forgotten only once the window is live at the destination
    // (leaf proof, same pass). Exactly one row for w1b publishes
    // throughout (item 11).
    let (mut engine, _a1, a2, _b1, b2) = boot_two_displays_second_views();
    let others = |w1b: WindowFact| {
        vec![
            fact("w1", "out-a", 0),
            w1b,
            fact("w2", "out-b", 800),
            fact("w2b", "out-b", 900),
        ]
    };
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            others(minimized_fact("w1b", "out-a", 50)),
            None,
            None,
            Vec::new(),
        ),
    );
    let w1 = WindowId("w1b".to_owned());
    let a2_key = domain_key("out-a", &a2);
    let b2_key = domain_key("out-b", &b2);
    assert!(
        engine.world.layout.has_minimized_slot(&a2_key, &w1),
        "minimize stores the source slot on a2"
    );
    let mut held_b = report(
        5,
        vec![screen("out-a", 0, panel_a())],
        others(minimized_fact("w1b", "out-b", 1000)),
        None,
        None,
        Vec::new(),
    );
    held_b.held_screens = vec![crate::world_report::HeldScreenRow {
        output: OutputId("out-b".to_owned()),
        ordinal: 1,
        diagnostic: crate::world_report::RowDiagnostic {
            scope: crate::world_report::AuthorityScope::Output(OutputId("out-b".to_owned())),
            row: crate::world_report::RowDiagnosticLane::Screen,
            id: Some("out-b".to_owned()),
            kind: RowDiagnosticKind::Unreadable,
        },
    }];
    let held_reply = accepted(&mut engine, &held_b);
    assert!(
        engine.world.layout.has_minimized_slot(&a2_key, &w1),
        "held destination with no slot keeps the source slot restorable"
    );
    assert_eq!(
        held_reply
            .windows
            .iter()
            .filter(|row| row.lifetime.0 == "w1b")
            .count(),
        1,
        "exactly one w1b row publishes into the held destination"
    );
    // Two readable minimized reports at the destination: adoption
    // restages the core home to out-b, but no slot is ever stored
    // there for an already-minimized move, so the source slot must
    // survive both (the guard), not just the held report.
    for seq in [6, 7] {
        let _ = accepted(
            &mut engine,
            &report(
                seq,
                two_screens(),
                others(minimized_fact("w1b", "out-b", 1000)),
                None,
                None,
                Vec::new(),
            ),
        );
        assert!(
            !engine.world.layout.has_minimized_slot(&b2_key, &w1),
            "no destination slot is fabricated for a minimized move"
        );
        assert!(
            engine.world.layout.has_minimized_slot(&a2_key, &w1),
            "source slot survives while the destination holds no slot (seq {seq})"
        );
    }
    let _ = accepted(
        &mut engine,
        &report(
            8,
            two_screens(),
            others(fact("w1b", "out-b", 1000)),
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(
        !engine.world.layout.has_minimized_slot(&a2_key, &w1),
        "live at the destination, the prune forgets the source slot"
    );
}

#[test]
fn visible_move_into_held_scope_keeps_exactly_one_row() {
    // Item 11a: w1 moves visibly into a held (incomplete-screen) scope
    // on out-b. The old domain stores a slot; the held target has no
    // layout entry for w1. Exactly one row must publish, homed at the
    // held target.
    let (mut engine, _a1, _a2, _b1, b2) = boot_two_displays_second_views();
    let mut screens = two_screens();
    screens[1].complete = false;
    let reply = accepted(
        &mut engine,
        &report(
            4,
            screens,
            vec![
                fact("w1", "out-b", 1000),
                fact("w1b", "out-a", 50),
                fact("w2", "out-b", 800),
                fact("w2b", "out-b", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    let rows: Vec<_> = reply
        .windows
        .iter()
        .filter(|row| row.lifetime.0 == "w1")
        .collect();
    assert_eq!(rows.len(), 1, "w1 keeps exactly one row: {rows:?}");
    assert_eq!(rows[0].output.0, "out-b");
    assert_eq!(rows[0].workspace, b2);
}

#[test]
fn absent_fact_with_moved_home_keeps_exactly_one_row() {
    // Item 11b: w1 minimises on a1 (slot there), then is observed
    // minimised on out-b so its home moves to b2 (no layout entry
    // there), then its fact goes absent in an incomplete inventory.
    // The slot row must still publish exactly once, at the moved home.
    let (mut engine, _a1, _a2, _b1, b2) = boot_two_displays_second_views();
    let boot_facts = |w1: WindowFact| {
        vec![
            w1,
            fact("w1b", "out-a", 50),
            fact("w2", "out-b", 800),
            fact("w2b", "out-b", 900),
        ]
    };
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            boot_facts(minimized_fact("w1", "out-a", 0)),
            None,
            None,
            Vec::new(),
        ),
    );
    let _ = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            boot_facts(minimized_fact("w1", "out-b", 1000)),
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        member_home(&engine, "w1"),
        domain_key("out-b", &b2),
        "precondition: home moved to b2"
    );
    let mut gap = report(
        6,
        two_screens(),
        vec![
            fact("w1b", "out-a", 50),
            fact("w2", "out-b", 800),
            fact("w2b", "out-b", 900),
        ],
        None,
        None,
        Vec::new(),
    );
    gap.inventory_complete = false;
    let reply = accepted(&mut engine, &gap);
    let rows: Vec<_> = reply
        .windows
        .iter()
        .filter(|row| row.lifetime.0 == "w1")
        .collect();
    assert_eq!(rows.len(), 1, "w1 keeps exactly one row: {rows:?}");
    assert_eq!(rows[0].output.0, "out-b");
    assert_eq!(rows[0].workspace, b2);
}

#[test]
fn two_stale_slots_without_homing_keep_exactly_one_row() {
    // Item 11b variant: two slots remain and neither staged nor core
    // homing exists (member gone, fact absent). The publish guard must
    // not drop every row: exactly one row survives.
    let (mut engine, a1, _a2, _b1, b2) = boot_two_displays_second_views();
    let others = |w1: WindowFact| {
        vec![
            w1,
            fact("w1b", "out-a", 50),
            fact("w2", "out-b", 800),
            fact("w2b", "out-b", 900),
        ]
    };
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            others(minimized_fact("w1", "out-a", 0)),
            None,
            None,
            Vec::new(),
        ),
    );
    let _ = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            others(fact("w1", "out-b", 1000)),
            None,
            None,
            Vec::new(),
        ),
    );
    let _ = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            others(minimized_fact("w1", "out-b", 1000)),
            None,
            None,
            Vec::new(),
        ),
    );
    let w1 = WindowId("w1".to_owned());
    // The second slot is forced: the item-10 source prune may already
    // have removed the stale a1 slot, but the publish guard must hold
    // for any two-slot state however reached.
    let _ = a1;
    if !engine
        .world
        .layout
        .has_minimized_slot(&domain_key("out-a", &_a2), &w1)
    {
        let snapshot = engine
            .world
            .layout
            .restore_slot_snapshot(&domain_key("out-b", &b2), &w1)
            .expect("b2 slot present");
        engine
            .world
            .layout
            .install_minimized_slot(&domain_key("out-a", &_a2), &w1, snapshot);
    }
    assert!(
        engine
            .world
            .layout
            .has_minimized_slot(&domain_key("out-a", &_a2), &w1)
            && engine
                .world
                .layout
                .has_minimized_slot(&domain_key("out-b", &b2), &w1),
        "precondition: both slots present"
    );
    engine.world.workspace.members.remove(&w1);
    let mut gap = report(
        7,
        two_screens(),
        vec![
            fact("w1b", "out-a", 50),
            fact("w2", "out-b", 800),
            fact("w2b", "out-b", 900),
        ],
        None,
        None,
        Vec::new(),
    );
    gap.inventory_complete = false;
    let reply = accepted(&mut engine, &gap);
    let rows: Vec<_> = reply
        .windows
        .iter()
        .filter(|row| row.lifetime.0 == "w1")
        .collect();
    assert_eq!(rows.len(), 1, "w1 keeps exactly one row: {rows:?}");
}

#[test]
fn mid_migration_slot_at_held_target_keeps_row_at_target() {
    // Item 11c: the session relocation moved w2b's restore slot to the
    // migration target (out-a, b2) while homing still reads the source
    // (out-b, b2), and the incomplete inventory holds both migration
    // endpoints. The row must publish once at the target under Hold,
    // never at the source.
    use crate::world_report::{TransferKind, TransferTarget};
    use crate::world_settlement_state::RetainedTransfer;

    let (mut engine, _a1, _a2, _b1, b2) = boot_two_displays_second_views();
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            vec![
                fact("w1", "out-a", 0),
                fact("w1b", "out-a", 50),
                fact("w2", "out-b", 800),
                minimized_fact("w2b", "out-b", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    let source = domain_key("out-b", &b2);
    let target = domain_key("out-a", &b2);
    assert!(
        engine.tx(|tx| tx.relocate_session_for_move(&source, &target)),
        "precondition: session relocated to the target"
    );
    engine
        .world
        .workspace
        .mapping
        .entry("out-a".to_owned())
        .or_default()
        .push(b2.clone());
    engine.world.settlement.retained.push(RetainedTransfer {
        target: TransferTarget {
            operation_id: "op-mig-test".to_owned(),
            kind: TransferKind::Migration,
            target_output: OutputId("out-a".to_owned()),
            target_workspace: b2.clone(),
            follow: false,
            held: false,
        },
        command_seq: Some(99),
        policy: false,
        fresh_placement: false,
        source_output: OutputId("out-b".to_owned()),
        source_workspace: b2.clone(),
        members: vec![WindowId("w2b".to_owned())],
        migration_refill: None,
        migration_parent_op: None,
        migration_initial_empty: false,
        migration_source_index: None,
        migration_source_view: None,
        migration_target_view: None,
        migration_terminal: None,
        migration_selection_rev: None,
        pending_member: None,
        member_predecessors: Vec::new(),
        predecessor_overflowed: false,
        pending_members: std::collections::BTreeMap::new(),
        pending_view: None,
        detached_destination: None,
        swap: None,
    });
    let mut gap = report(
        5,
        two_screens(),
        vec![
            fact("w1", "out-a", 0),
            fact("w1b", "out-a", 50),
            fact("w2", "out-b", 800),
            minimized_fact("w2b", "out-b", 900),
        ],
        None,
        None,
        Vec::new(),
    );
    gap.inventory_complete = false;
    let reply = accepted(&mut engine, &gap);
    let rows: Vec<_> = reply
        .windows
        .iter()
        .filter(|row| row.lifetime.0 == "w2b")
        .collect();
    assert_eq!(rows.len(), 1, "w2b keeps exactly one row: {rows:?}");
    assert_eq!(rows[0].output.0, "out-a");
    assert_eq!(rows[0].workspace, b2);
    assert!(
        matches!(
            rows[0].membership_authority,
            crate::world_report::ScopeAuthority::Hold(_)
        ),
        "held target carries Hold membership: {rows:?}"
    );
}

#[test]
fn tiler_owned_return_gone_active_workspace_falls_back_to_first() {
    // D7 follow-up: out-b was showing b2 when unplugged, but b2 is no
    // longer among out-b's owned units at return (the shrink a chained
    // reclaim performs when another origin takes a unit back). The
    // returning display falls back to its first workspace instead of
    // resurrecting the gone active workspace.
    let (mut engine, _a1, _a2, b1, b2) = boot_two_displays_second_views();
    let _gone = accepted(
        &mut engine,
        &report(
            4,
            vec![screen("out-a", 0, panel_a())],
            vec![
                fact("w1", "out-a", 0),
                fact("w1b", "out-a", 50),
                fact("w2", "out-a", 800),
                fact("w2b", "out-a", 900),
            ],
            None,
            None,
            Vec::new(),
        ),
    );
    let entry = engine
        .world
        .workspace
        .displaced
        .get_mut("out-b")
        .expect("out-b displaced at disconnect");
    assert_eq!(
        entry.active_view.as_deref(),
        Some(b2.as_str()),
        "precondition: disconnect-time active workspace is b2"
    );
    entry.owned.retain(|id| id != b2.as_str());
    entry.workspaces.retain(|id| id != b2.as_str());
    assert!(
        !entry.owned.iter().any(|id| id == b2.as_str()),
        "precondition: b2 no longer owned at return"
    );
    let settled = accepted(
        &mut engine,
        &report(
            5,
            vec![screen("out-a", 0, panel_a())],
            vec![fact("w1", "out-a", 0), fact("w1b", "out-a", 50)],
            None,
            None,
            Vec::new(),
        ),
    );
    let _ = settled;
    let back = accepted(
        &mut engine,
        &report(
            7,
            two_screens(),
            vec![fact("w1", "out-a", 0), fact("w1b", "out-a", 50)],
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        displayed_view(&engine, "out-b").as_deref(),
        Some(b1.as_str()),
        "gone disconnect-time workspace falls back to the first: {back:?}"
    );
}
