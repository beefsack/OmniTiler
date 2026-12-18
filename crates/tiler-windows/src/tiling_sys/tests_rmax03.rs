#![forbid(unsafe_code)]
use super::{RenderFrameHealth, TileLoop};

/// Shared proof-style owner harness (no HWNDs, hooks, or live effects).
/// `pub(super)` so the R-MOV-03 live-adoption test reuses it directly.
pub(super) fn test_state() -> TileLoop {
    use tiler_core::connection::ApplicationIdentity;
    use tiler_core::ids::{GenerationId, OwnerId};
    let owner = OwnerId::parse("tiler-windows").expect("owner");
    let generation = GenerationId::parse("rmax03-adapter").expect("generation");
    // Fixture windows are owned by the test process. A real own-pid
    // handshake would exclude every one of them as own-process, so bind a
    // synthetic owner identity instead (the core still sees the fixtures as
    // foreign clients).
    let identity = ApplicationIdentity {
        app_id: None,
        executable: Some("c:\\tiler-test.exe".to_owned()),
        process_id: Some("1".to_owned()),
    };
    TileLoop {
        world: super::world_owner::WorldOwner::bootstrap_ids_with_identity(
            owner.as_str(),
            generation.as_str(),
            identity,
        )
        .expect("world owner bootstrap"),
        tokens: crate::tiling::TokenMap::default(),
        stable: std::collections::HashMap::new(),
        managed: std::collections::HashSet::new(),
        active: std::collections::HashSet::new(),
        gesture_before: std::collections::HashMap::new(),
        gesture_end_cursor: std::collections::HashMap::new(),
        gesture_override: None,
        gesture_start_key: std::collections::HashMap::new(),
        gesture_start_tag: std::collections::HashMap::new(),
        gesture_seq: std::collections::HashMap::new(),
        next_gesture_seq: 0,
        tick: 0,
        scope: Vec::new(),
        scope_hosts: Vec::new(),
        trace: false,
        suspended: false,
        suspended_limited: false,
        // NUL log sink: no test asserts on log bytes, and a relative
        // file would interleave garbage across parallel tests into the
        // crate directory on every run.
        log_path: crate::owner_log::OwnerLog::disabled(),
        // No durable baseline writes in the synthetic harness: the device
        // path cannot host the atomic slot, and capture fails closed.
        preimage_dir: std::path::PathBuf::from("NUL"),
        last_observation_skips: Vec::new(),
        keyboard: crate::snapkey::KeyboardConfig::disabled(),
        inner_gap: crate::tiling::INNER_GAP,
        outer_gap: crate::tiling::OUTER_GAP,
        settings_live: None,
        settings_dir: None,
        last_bindings: std::sync::Arc::new(Default::default()),
        cli_overrides: crate::tiling::CliOverrides::default(),
        scope_adopted: crate::settings::startup_mode(None),
        snap_dropped: 0,
        cb_diag_dropped: 0,
        cb_diag_filtered: 0,
        cb_outbox_dropped: 0,
        mask_sends: 0,
        mask_send_max_us: 0,
        cb_timing_count: 0,
        cb_timing_p99_us: 0,
        cb_timing_max_us: 0,
        cb_timing_saturated: 0,
        cb_timing_bands: [0; crate::snapkey::CALLBACK_DURATION_PUBLISHED_BAND_COUNT],
        snap_origins: std::collections::HashMap::new(),
        snap_advance: None,
        resize_repeat: None,
        last_enumerated: 0,
        last_native_order: Vec::new(),
        applied_homing: std::collections::HashMap::new(),
        applied_views: std::collections::HashMap::new(),
        output_tokens: std::collections::HashMap::new(),
        monitor_identities: std::collections::HashMap::new(),
        member_tokens: std::collections::BTreeMap::new(),
        member_rects: std::collections::HashMap::new(),
        hidden_claims: std::collections::BTreeMap::new(),
        member_identity: std::collections::BTreeMap::new(),
        member_tags: std::collections::BTreeMap::new(),
        active_output: String::new(),
        last_genuine_output: None,
        taskbar_pager: true,
        pager_overlays: None,
        pager_clicks: std::sync::Arc::new(std::sync::Mutex::new(None)),
        pager_served: Vec::new(),
        pager_retry_at: None,
        pager_taskbar_dirty: false,
        pager_hook_pid: None,
        pager_areas_fp: 0,
        pager_primary: None,
        pager_secondaries: Vec::new(),
        pager_native_dirty: true,
        pager_gate_dirty: true,
        pager_present_dirty: true,
        pager_presented_rev: None,
        pager_elevation: super::PagerElevationCache::default(),
        pager_icon_cache: crate::pager_icons::PagerIconCache::new(),
        pager_icon_service: None,
        pager_icon_retry_at: None,
        pager_suppress_last: None,
        pager_gate_last: None,
        pager_cells_last: None,
        pager_refusals: std::collections::HashMap::new(),
        born_fullscreen: std::collections::BTreeSet::new(),
        seen_nonfullscreen: std::collections::BTreeSet::new(),
        last_foreground: 0,
        known_outputs: Vec::new(),
        last_hwnds: std::collections::HashSet::new(),
        minimized_omitted: std::collections::HashSet::new(),
        pending_closed: std::collections::BTreeMap::new(),
        last_areas: Vec::new(),
        hint_logged: std::collections::HashMap::new(),
        hint_entries: std::collections::HashMap::new(),
        hint_pending: std::collections::HashMap::new(),
        fixed_birth_candidates: std::collections::BTreeSet::new(),
        hint_worker: None,
        diag_pending: std::collections::HashMap::new(),
        diag_emitted: std::collections::HashMap::new(),
        diag_class: std::collections::HashMap::new(),
        diag_emit_seq: std::collections::HashMap::new(),
        diag_coalesced: std::collections::HashSet::new(),
        vis_diag: super::VisibilityDiagnostics::default(),
        suspend_started: None,
        restore_wake: None,
        border: crate::active_border::ActiveBorderOptions::default(),
        pager_highlight: crate::pager_highlight::PagerHighlightStyle::default(),
        border_overlay: crate::active_border_sys::BorderOverlay::default(),
        border_last: None,
        accent_seen: 0,
        accent_shared: crate::active_border::AccentCache::default(),
        accent_owner: crate::ffi::OwnerAccentSource::new(),
        underlay: crate::group_underlay::GroupUnderlayOptions::default(),
        underlay_overlay: crate::active_border_sys::UnderlayOverlay::default(),
        underlay_last: None,
        move_kind: std::collections::HashMap::new(),
        gesture_start_cursor: std::collections::HashMap::new(),
        gesture_started_sent: std::collections::HashSet::new(),
        preview_overlay: crate::active_border_sys::PreviewOverlay::default(),
        preview_last: None,
        preview_bound: std::collections::HashMap::new(),
        gesture_preview_start: std::collections::HashMap::new(),
        preview_dead: std::collections::HashSet::new(),
        esc_latched: std::collections::HashSet::new(),
        gesture_esc_seq: std::collections::HashMap::new(),
        gesture_end_seq: std::collections::HashMap::new(),
        underlay_chord_last: false,
        float_rects: std::collections::HashMap::new(),
        intent_snapshot: std::collections::BTreeMap::new(),
        fixed_auto_seen: std::collections::BTreeSet::new(),
        born_first_exit: std::collections::BTreeSet::new(),
        overlay_now: std::collections::HashMap::new(),
        input_bridge: None,
        render_bridge: None,
        cursor_wake: super::cursor_wake::CursorWake::new(),
        render_frames: RenderFrameHealth::default(),
    }
}

#[test]
fn observation_skip_trace_names_reasons_once_per_change() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "omnitiler-skips-{}-{stamp}.log",
        std::process::id()
    ));
    let mut state = test_state();
    state.trace = true;
    state.log_path = crate::owner_log::OwnerLog::proof_at(&path);
    let skips = vec![
        ("w24".to_owned(), "fullscreen".to_owned()),
        ("w25".to_owned(), "minimized".to_owned()),
    ];
    state.note_observation_skips(&skips);
    state.log_path.shutdown();
    let first = std::fs::read_to_string(&path).expect("first row");
    assert!(first.contains("\"event\":\"world-observation-skips\""));
    assert!(first.contains("\"w24\"") && first.contains("\"fullscreen\""));
    assert!(first.contains("\"w25\"") && first.contains("\"minimized\""));
    // An unchanged set stays quiet; a cleared set re-arms without a row.
    state.note_observation_skips(&skips);
    state.note_observation_skips(&[]);
    state.log_path.shutdown();
    let after_quiet = std::fs::read_to_string(&path).expect("quiet rows");
    state.log_path = crate::owner_log::OwnerLog::open_in_append(
        tiler_log::Level::Debug,
        path.parent().unwrap(),
        Some(&path),
    )
    .expect("append owner");
    assert_eq!(after_quiet, first);
    // A changed set emits exactly one more row.
    state.note_observation_skips(&[("w26".to_owned(), "hidden".to_owned())]);
    state.log_path.shutdown();
    let changed = std::fs::read_to_string(&path).expect("changed row");
    assert_eq!(changed.lines().count(), 2);
    assert!(changed.contains("\"w26\"") && changed.contains("\"hidden\""));
    let _ = std::fs::remove_file(path);
}
