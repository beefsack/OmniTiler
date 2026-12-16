#![forbid(unsafe_code)]
//! Offline regressions for [`super::world_summary`] over the real owner
//! seam: a staged `TileLoop` dispatches one observation through the
//! production `WorldOwner`, acks the accepted reply, and the summary is
//! built only from the borrowed `last_reply()` plus tick caches. No live
//! desktop, no native calls, no shell reads.

use super::super::rmax03_adapter_tests;
use super::world_summary;
use tiler_core::geometry::Rect;
use tiler_core::world_engine::WorldOutcome;
use tiler_core::world_report::WorldReplyV4;

fn area() -> super::super::MonitorArea {
    super::super::MonitorArea {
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

fn observed_window() -> super::super::ObservedWindow {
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
    super::super::ObservedWindow {
        hwnd: 101,
        token: "w1".to_owned(),
        outer,
        visible,
        insets: crate::tiling::FrameInsets::measure(outer, visible),
        identity: super::super::ObservedTarget {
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

fn parse(summary: &str) -> serde_json::Value {
    serde_json::from_str(summary).expect("summary must be valid JSON")
}

/// Drive the real seam: stage the linked managed window `w1`, dispatch
/// one observation through the production owner, deliver and ack so
/// `last_reply()` borrows the accepted ready reply.
fn ready_state() -> (super::super::TileLoop, WorldReplyV4, String) {
    let mut state = rmax03_adapter_tests::test_state();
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
    // Seed tick caches under the observed token before dispatch (the
    // admission stamps read the overlay snapshot), exactly as an
    // observation pass primes them.
    state.overlay_now.insert("w1".to_owned(), (false, false));
    state
        .diag_class
        .insert("w1".to_owned(), "OmniTilerTest".to_owned());

    let observed = vec![observed_window()];
    let retained: Vec<super::super::RetainedRow> = Vec::new();
    let areas = vec![area()];
    // Borrow split (the same seam production uses): move the owner out
    // so `state.inputs()` can borrow the rest of `state` immutably while
    // the owner dispatches, then put the delivering owner back.
    let mut world = std::mem::replace(
        &mut state.world,
        super::super::world_owner::WorldOwner::bootstrap_ids("tiler-windows", "rmax03-adapter")
            .expect("placeholder bootstrap"),
    );
    // Two production-shaped turns: the first accepts the bootstrap and
    // the second carries the admitted linked window (the tick's
    // catch-up shape). Only the second reply's ack applies.
    let mut reply = None;
    for turn in 0..2 {
        let report = world
            .try_dispatch_observation(&state.inputs(), Some(&observed), &retained, &areas, 0, 0)
            .expect("dispatch");
        let accepted = match world.deliver_production(&report) {
            WorldOutcome::Accepted(reply) => reply,
            other => panic!("expected accepted on turn {turn}, got {other:?}"),
        };
        let mut pending = state.pending_closed.clone();
        let (ack, _) = world.ack(&accepted, &mut pending);
        if turn == 1 {
            assert!(
                matches!(ack, super::super::world_sequencer::AckOutcome::Applied(_)),
                "seed ack must apply"
            );
            reply = Some(accepted);
        }
    }
    let reply = reply.expect("second-turn accepted reply");
    assert!(reply.ready, "seed reply must be ready");
    assert!(
        !reply.windows.is_empty(),
        "seeded observation must admit the linked window"
    );
    state.world = world;
    // The core remints the observed token as the reply lifetime; seed
    // the tick caches under that actual lifetime so the summary joins.
    let lifetime = reply.windows[0].lifetime.0.clone();
    state.overlay_now.insert(lifetime.clone(), (false, false));
    state
        .diag_class
        .insert(lifetime.clone(), "OmniTilerTest".to_owned());
    (state, reply, lifetime)
}

#[test]
fn empty_before_any_ready_reply() {
    let state = rmax03_adapter_tests::test_state();
    let summary = world_summary(&state);
    let value = parse(&summary);
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["outputs"], serde_json::json!([]));
    assert_eq!(value["windows"], serde_json::json!([]));
}

#[test]
fn linked_managed_window_summary_counts_and_hides_identities() {
    let (state, reply, lifetime) = ready_state();
    let summary = world_summary(&state);
    let value = parse(&summary);

    // Closed v1 top level, exact indexed ids, virtualised mode.
    let top: std::collections::BTreeSet<&str> = value
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        top,
        ["outputs", "schema_version", "windows"]
            .into_iter()
            .collect()
    );
    assert_eq!(value["schema_version"], 1);
    let outputs = value["outputs"].as_array().expect("outputs");
    assert_eq!(
        outputs.len(),
        reply.outputs.len(),
        "one summary output per reply output"
    );
    assert!(!outputs.is_empty(), "linked window implies a live output");
    for (index, output) in outputs.iter().enumerate() {
        assert_eq!(output["opaque_id"], format!("out-{index}"));
        assert_eq!(output["workspace_mode"], "virtualised");
        assert_eq!(
            output["workspace_count"],
            value_usize(output["workspaces"].as_array().expect("workspaces"))
        );
        for (ws_index, workspace) in output["workspaces"]
            .as_array()
            .expect("workspaces")
            .iter()
            .enumerate()
        {
            assert_eq!(workspace["index"], ws_index);
        }
    }

    // Exactly the reply's windows, indexed w-0.., joined to the reply's
    // output/workspace arithmetic with exact counts.
    let windows = value["windows"].as_array().expect("windows");
    assert_eq!(windows.len(), reply.windows.len());
    let ground = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == lifetime)
        .expect("linked window row");
    let ground_output = outputs
        .iter()
        .position(|output| {
            output["opaque_id"] == format!("out-{}", output_index(&reply, &ground.output.0))
        })
        .expect("ground output");
    let ground_ws_index = workspace_index_of(&value, ground_output, &ground.workspace, &reply);
    let row = windows
        .iter()
        .find(|row| {
            row["output"] == format!("out-{ground_output}")
                && row["workspace_index"] == ground_ws_index
        })
        .expect("summary row for the linked window");
    assert_eq!(
        row["opaque_id"],
        format!(
            "w-{}",
            windows
                .iter()
                .position(|item| item == row)
                .expect("row index")
        )
    );
    // Cached facts only: seeded class survives the allowlist; seeded
    // overlay (false, false) publishes proven booleans; sticky and
    // minimized stay honestly null (Windows has no sticky fact and the
    // tick omission set proves nothing here).
    assert_eq!(row["app_class_or_hash"], "OmniTilerTest");
    assert_eq!(row["state"]["maximized"], false);
    assert_eq!(row["state"]["fullscreen"], false);
    assert!(
        row["state"]["sticky"].is_null(),
        "sticky unknown on Windows"
    );
    assert!(row["state"]["minimized"].is_null(), "minimized unproven");
    assert_eq!(row["state"]["floating"], ground.floating);
    if let Some(frame) = ground.effective_frame {
        assert_eq!(
            row["rect"],
            serde_json::json!([frame.x, frame.y, frame.w, frame.h])
        );
    }

    // Exact per-workspace counts over the same reply rows.
    let workspace = &value["outputs"][ground_output]["workspaces"][ground_ws_index];
    let home_rows: Vec<_> = reply
        .windows
        .iter()
        .filter(|item| item.output.0 == ground.output.0 && item.workspace == ground.workspace)
        .collect();
    let expected_floating = home_rows.iter().filter(|item| item.floating).count();
    assert_eq!(workspace["floating"], expected_floating);
    let expected_tiled = home_rows
        .iter()
        .filter(|item| row_is_tiled(&state, item))
        .count();
    assert_eq!(workspace["tiled"], expected_tiled);
    assert_eq!(workspace["fullscreen"], 0);
    assert_eq!(workspace["sticky"], 0);

    // No identity leakage: no title, exe path, SID, hwnd, pid, lifetime
    // string, device name, or logical workspace/output id survives.
    for needle in [
        lifetime.as_str(),
        "DEV1",
        ground.output.0.as_str(),
        ground.workspace.as_str(),
        "app.exe",
        "C:\\Apps",
        "S-1-5",
        "101",
        "202",
        "tag-1",
        "proc-1",
    ] {
        assert!(
            !summary.contains(needle),
            "summary leaked {needle:?}: {summary}"
        );
    }
    assert!(!summary.contains("title"), "no title field: {summary}");
}

#[test]
fn removed_unknown_facts_stay_null_and_counts_drop() {
    let (mut state, reply, lifetime) = ready_state();
    let ground = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == lifetime)
        .expect("linked window row")
        .clone();
    // Simulate the window leaving live membership: every tick cache
    // drops it, exactly as rows.rs pruning does on close.
    state.overlay_now.remove(&lifetime);
    state.diag_class.remove(&lifetime);
    state.minimized_omitted.clear();

    let summary = world_summary(&state);
    let value = parse(&summary);
    let windows = value["windows"].as_array().expect("windows");
    let row = windows
        .iter()
        .find(|row| row["output"].is_string())
        .expect("row with an indexed output");
    // Unknown proves null everywhere the cache no longer speaks, and
    // the tiled positive-evidence rule drops the count accordingly.
    assert!(row["app_class_or_hash"].is_null());
    assert!(row["state"]["maximized"].is_null());
    assert!(row["state"]["fullscreen"].is_null());
    assert!(row["state"]["minimized"].is_null());
    assert!(row["state"]["sticky"].is_null());
    assert_eq!(row["state"]["tiled"], false);
    assert!(row["hold_or_refusal_reason"].is_null() || row["hold_or_refusal_reason"].is_string());

    // Title-like / path-like cached classes never pass the grammar.
    state
        .diag_class
        .insert(lifetime.clone(), "/tmp/Secret Title.pdf".to_owned());
    state.overlay_now.insert(lifetime.clone(), (true, true));
    let summary = world_summary(&state);
    let value = parse(&summary);
    let windows = value["windows"].as_array().expect("windows");
    let row = windows
        .iter()
        .find(|row| row["output"].is_string())
        .expect("row with an indexed output");
    assert!(
        row["app_class_or_hash"].is_null(),
        "hostile class drops to null"
    );
    assert_eq!(row["state"]["maximized"], true);
    assert_eq!(row["state"]["fullscreen"], true);
    assert!(
        !summary.contains("Secret"),
        "hostile class text never emitted"
    );
    assert!(!summary.contains(&lifetime), "lifetime token never emitted");
    let _ = ground;
}

fn value_usize(array: &[serde_json::Value]) -> serde_json::Value {
    serde_json::json!(array.len())
}

fn output_index(reply: &WorldReplyV4, output: &str) -> usize {
    reply
        .outputs
        .iter()
        .position(|row| row.output.0 == output)
        .expect("reply output")
}

fn workspace_index_of(
    value: &serde_json::Value,
    output_pos: usize,
    workspace: &str,
    reply: &WorldReplyV4,
) -> usize {
    let output = &reply.outputs[output_pos];
    let mut rows: Vec<_> = reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output.output.0)
        .collect();
    rows.sort_by_key(|row| row.order);
    let expected = rows
        .iter()
        .position(|row| row.id == workspace)
        .expect("ground workspace in reply");
    assert_eq!(
        value["outputs"][output_pos]["workspaces"][expected]["index"],
        expected
    );
    expected
}

fn row_is_tiled(
    state: &super::super::TileLoop,
    row: &tiler_core::world_report::WindowDesire,
) -> bool {
    let hold = row
        .membership_authority
        .hold_reason()
        .or_else(|| row.frame_authority.hold_reason())
        .or_else(|| {
            row.state
                .iter()
                .find_map(|target| target.authority.hold_reason())
        });
    let fullscreen = state
        .overlay_now
        .get(row.lifetime.0.as_str())
        .map(|(_, fullscreen)| *fullscreen);
    row.allocation.is_some() && !row.floating && hold.is_none() && fullscreen != Some(true)
}
