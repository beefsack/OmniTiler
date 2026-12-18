#![forbid(unsafe_code)]
use super::*;
use tiler_core::ids::{GenerationId, OwnerId};

mod bridges;

pub(super) fn run_tile_loop(
    dir: &Path,
    me: &ProcessIdentity,
    store: &LedgerStore,
    run: TileRun,
) -> Result<()> {
    // Before hooks and every early return: clears stale foreground
    // dedup on creation; its drop (stop after unhook, or any return)
    // clears again. Snapshot suspension needs no guard: the per-run
    // sink below starts unsuspended and dies with its joined pump.
    let foreground_guard = super::observe::ForegroundDeliveryGuard::new();
    let TileRun {
        log_path,
        seconds,
        trace,
        mut keyboard,
        mut mouse_snap,
        mut first_run,
        first_run_pending,
        mut inner_gap,
        mut outer_gap,
        mut settings_dir,
        mut settings_live,
        cli_overrides,
        mut scope,
        mut scope_hosts,
        mut border,
        mut pager_highlight,
        mut underlay,
    } = run;
    // Prevention needs an active loop: the guarded setup already captured
    // the preimage plus the initial effect. The live settings poll may flip
    // this per pump.
    let mut snap_want = mouse_snap;
    ensure_pm_v2()?;
    let owner = OwnerId::parse(OWNER_ID).expect("static owner token is valid");
    let generation =
        GenerationId::parse(&me.process_creation).ok_or_else(|| err("error: bad generation"))?;
    // Console wake for this run: the `run_product`-owned guard (alive
    // through restoration after this loop returns) publishes the wake
    // event; this snapshot's cloned `Arc` keeps it valid for every wait
    // below. The handler only latches the terminal stop and signals
    // this wake; teardown stays on the existing loop-head path (and,
    // for termination kinds, completion is signaled at guard drop after
    // restoration). A missing snapshot degrades to no console wake,
    // never a refused run.
    let console_wake = crate::tray_sys::console_wake_snapshot();
    if console_wake.is_none() {
        log_json_at(
            &log_path,
            serde_json::json!({"event":"console-guard","outcome":"unavailable"}),
        );
    }
    // First-run preset under the owner lease: the lease refusal already
    // stopped a second owner before any UI, and the resolved choice
    // reapplies every explicit CLI lane before effects or hooks.
    if let Some(pending) = first_run_pending {
        let resolved = resolve_first_run(dir, me, pending, &cli_overrides, &log_path)?;
        keyboard = KeyboardConfig {
            takeover: !resolved.options.no_keyboard_snap_takeover,
            allow_win_l: resolved.options.allow_win_l,
        };
        mouse_snap = !resolved.options.no_mouse_snap_prevention;
        snap_want = mouse_snap;
        first_run = resolved.first_run;
        inner_gap = resolved.options.inner_gap;
        outer_gap = resolved.options.outer_gap;
        settings_dir = resolved.settings_dir;
        settings_live = resolved.live;
        scope = resolved.options.scope_exes.clone();
        scope_hosts = resolved.options.scope_hosts.clone();
        border = resolved.options.border;
        pager_highlight = resolved.options.pager_highlight;
        underlay = resolved.options.underlay;
    }
    // Terminal signal latched during first-run (confirmed session end,
    // quit, or console control): leave cleanly before recovery reads,
    // hooks, or any reconcile write of this run. The lifecycle teardown
    // after this call still owns restore/watcher handling.
    if let Some(cause) = crate::tray_sys::terminal_stop_token() {
        log_json_at(
            &log_path,
            serde_json::json!({"event":"loop-exit","cause":cause}),
        );
        return Ok(());
    }
    // Recover chrome and topmost bands before any observation can classify
    // them as application-owned state or rotate the old membership tags.
    let restored = super::recover_durable_preimages(dir, &me.process_creation);
    if restored > 0 {
        log_json_at(
            &log_path,
            serde_json::json!({
                "event": "durable-preimage-restore",
                "outcome": "restored",
                "count": restored,
            }),
        );
    }
    // Seed hidden claims from the exact startup ledger under this lease:
    // after the startup initial commit the committed record carries either
    // zero claims or the exact adopted claims re-owned by this owner. A
    // read failure or an owner mismatch fails closed before any hook,
    // observation, or admission can invent membership for a claimed HWND.
    let seeded_hidden_claims = seed_hidden_claims(store, me)?;
    if !seeded_hidden_claims.is_empty() {
        log_json_at(
            &log_path,
            serde_json::json!({
                "event": "startup-hidden-claims",
                "outcome": "seeded",
                "count": seeded_hidden_claims.len(),
            }),
        );
    }
    let last_bindings = std::sync::Arc::new(settings_live.as_ref().map_or_else(
        || crate::settings::build_bindings(&crate::settings::Settings::default()),
        |live| crate::settings::build_bindings(&live.settings),
    ));
    // Taskbar pager starts from the last-good saved opt-out (default on);
    // live edits hot-apply later through the settings lane.
    let startup_pager = settings_live
        .as_ref()
        .map(|live| live.settings.core.taskbar_pager)
        .unwrap_or(true);
    // Item 12 stage B: the saved scope mode adopts only on owner restart.
    // Computed before the owner moves the live settings in.
    let startup_scope = crate::settings::startup_mode(settings_live.as_ref());
    // Startup settings authority: one validated snapshot with explicit CLI
    // switches applied, accepted at revision 1 by the genuine connection.
    // Restart-only `mode` therefore adopts at startup instead of latching
    // handshake defaults until a later revision core would refuse as
    // restart-required.
    let startup_core_values = settings_live
        .as_ref()
        .map(|live| crate::settings::core_setting_values(&live.settings, &cli_overrides))
        .unwrap_or_default();
    let mut state = TileLoop {
        world: world_owner::WorldOwner::bootstrap_ids_with_settings(
            owner.as_str(),
            generation.as_str(),
            &startup_core_values,
        )
        .expect("world owner bootstrap"),
        tokens: TokenMap::default(),
        stable: HashMap::new(),
        managed: HashSet::new(),
        active: HashSet::new(),
        gesture_before: HashMap::new(),
        gesture_end_cursor: HashMap::new(),
        gesture_override: None,
        gesture_start_key: HashMap::new(),
        gesture_start_tag: HashMap::new(),
        gesture_seq: HashMap::new(),
        next_gesture_seq: 0,
        tick: 0,
        scope,
        scope_hosts,
        trace,
        suspended: false,
        suspended_limited: false,
        log_path: log_path.clone(),
        preimage_dir: dir.to_path_buf(),
        last_observation_skips: Vec::new(),
        keyboard,
        inner_gap,
        outer_gap,
        settings_live,
        settings_dir,
        last_bindings,
        scope_adopted: startup_scope,
        cli_overrides,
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
        snap_origins: HashMap::new(),
        snap_advance: None,
        resize_repeat: None,
        last_enumerated: 0,
        last_native_order: Vec::new(),
        applied_homing: HashMap::new(),
        applied_views: HashMap::new(),
        output_tokens: HashMap::new(),
        monitor_identities: HashMap::new(),
        member_tokens: std::collections::BTreeMap::new(),
        member_rects: HashMap::new(),
        hidden_claims: seeded_hidden_claims,
        member_identity: std::collections::BTreeMap::new(),
        member_tags: std::collections::BTreeMap::new(),
        active_output: String::new(),
        last_genuine_output: None,
        taskbar_pager: startup_pager,
        pager_overlays: None,
        pager_clicks: Arc::new(Mutex::new(None)),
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
        pager_elevation: PagerElevationCache::default(),
        pager_icon_cache: crate::pager_icons::PagerIconCache::new(),
        pager_icon_service: None,
        pager_icon_retry_at: None,
        pager_suppress_last: None,
        pager_gate_last: None,
        pager_cells_last: None,
        pager_refusals: HashMap::new(),
        born_fullscreen: BTreeSet::new(),
        seen_nonfullscreen: BTreeSet::new(),
        last_foreground: 0,
        known_outputs: Vec::new(),
        last_hwnds: HashSet::new(),
        minimized_omitted: HashSet::new(),
        pending_closed: std::collections::BTreeMap::new(),
        last_areas: Vec::new(),
        hint_logged: HashMap::new(),
        hint_entries: HashMap::new(),
        hint_pending: HashMap::new(),
        fixed_birth_candidates: std::collections::BTreeSet::new(),
        hint_worker: None,
        diag_pending: HashMap::new(),
        diag_emitted: HashMap::new(),
        diag_class: HashMap::new(),
        diag_emit_seq: HashMap::new(),
        diag_coalesced: HashSet::new(),
        vis_diag: VisibilityDiagnostics::default(),
        suspend_started: None,
        restore_wake: None,
        border,
        pager_highlight,
        border_overlay: BorderOverlay::default(),
        border_last: None,
        accent_seen: 0,
        accent_shared: crate::active_border::AccentCache::default(),
        accent_owner: crate::ffi::OwnerAccentSource::new(),
        underlay,
        underlay_overlay: UnderlayOverlay::default(),
        underlay_last: None,
        move_kind: HashMap::new(),
        gesture_start_cursor: HashMap::new(),
        gesture_started_sent: HashSet::new(),
        preview_overlay: PreviewOverlay::default(),
        preview_last: None,
        preview_bound: HashMap::new(),
        gesture_preview_start: HashMap::new(),
        preview_dead: HashSet::new(),
        esc_latched: HashSet::new(),
        gesture_esc_seq: HashMap::new(),
        gesture_end_seq: HashMap::new(),
        // Baseline from the physical levels at startup: a chord already
        // held across owner start must not count as a fresh transition on
        // the first wake (event-driven sampling has no 100ms poll to
        // absorb it).
        underlay_chord_last: {
            let (win_held, shift_held) = chord_held_now();
            tiler_core::visual::group_underlay_chord_held(win_held, shift_held)
        },
        float_rects: HashMap::new(),
        intent_snapshot: std::collections::BTreeMap::new(),
        fixed_auto_seen: BTreeSet::new(),
        born_first_exit: BTreeSet::new(),
        overlay_now: HashMap::new(),
        input_bridge: None,
        render_bridge: None,
        cursor_wake: super::cursor_wake::CursorWake::new(),
        render_frames: RenderFrameHealth::default(),
    };
    // Startup settings were applied at bootstrap revision 1 (settings
    // document plus explicit CLI switches), so this is the single startup
    // authority: no duplicate push that could drop CLI lanes. Surface the
    // retained reply's status and every diagnostic (key + kind) instead of
    // discarding them.
    if let Some(reply) = state.world.take_initial_settings_reply() {
        let accepted = reply.status == tiler_core::connection::SettingsStatus::Accepted;
        log_json_at(
            &log_path,
            serde_json::json!({
                "event": "settings-core",
                "outcome": if accepted { "accepted" } else { "refused" },
                "scope": "startup",
                "revision": reply.revision,
                "status": settings::settings_status_token(reply.status),
                "diagnostics": settings::settings_diagnostics_json(&reply.diagnostics),
            }),
        );
    }
    // Fixed-size admission, capacity anchor/no-space, default tiling, and the
    // workspace scope mode are core ingress now; the core adopts them for
    // subsequent admissions only, never reclassifying retained state.
    let startup_default = state
        .settings_live
        .as_ref()
        .map(|live| live.settings.core.workspace.default_tiled)
        .unwrap_or(true);
    log_json_at(
        &log_path,
        serde_json::json!({
            "event": "workspace-default",
            "default_tiled": startup_default,
            "outcome": "adopted",
            "scope": "startup",
        }),
    );
    // Item 12 stage B: the saved scope mode adopts only on owner restart.
    // The adopted mode stays in force for the whole run; later live edits
    // report drift without adopting. The core reads the mode from every
    // report ingress.
    let startup_scope = state.scope_adopted;
    log_json_at(
        &log_path,
        serde_json::json!({
            "event": "scope-mode",
            "mode": tiler_core::workspace_scope::mode_token(startup_scope),
            "outcome": "adopted",
            "scope": "startup",
        }),
    );
    let mut areas = all_monitors()?;
    let (mut monitor, mut monitor_count) = (areas[0].clone(), areas.len());
    let mode = "normal";
    // Visible takeover state: default on, explicit off.
    let takeover = state.keyboard.takeover;
    // Per-output-local workspaces start from live monitors: the mechanical
    // device-to-wire map assigns stable wire ids, and the core mints its
    // logical rings/views from the first report screens. The cached output
    // context primes below; trailing lifecycle is core-owned.
    sync_monitor_outputs(&mut state, &areas);
    // Physical identity is an adapter-read fact independent of geometry.
    // A failed query is unknown for every output this run.
    state.monitor_identities = crate::ffi::monitor_identities().unwrap_or_default();
    if state.active_output.is_empty()
        && let Some(first) = state.known_outputs.first().cloned()
    {
        state.active_output = first;
    }
    let mut tile_start = serde_json::json!({
        "event": "tile-start",
        "mode": mode,
        "trace": trace,
        "monitors": monitor_count,
        "work": [monitor.work.x, monitor.work.y, monitor.work.w, monitor.work.h],
        "full": [monitor.full.x, monitor.full.y, monitor.full.w, monitor.full.h],
        "inner": state.inner_gap,
        "outer": state.outer_gap,
        "keyboard": {"takeover": takeover, "allow_win_l": state.keyboard.allow_win_l},
        "mouse_snap_prevention": snap_want,
        "settings": state.settings_live.as_ref().map(|live| live.status.clone()),
        "first_run": first_run,
        "scope_count": state.scope.len(),
        "active_border": {
            "enabled": state.border.enabled,
            "width": state.border.style.width,
            "gap": state.border.style.gap,
            "radius": state.border.style.radius,
            "color": crate::active_border::render_color(state.border.style.color),
            "use_theme": state.border.style.use_theme,
        },
    });
    // Trace-only monotonic-to-wall calibration: one Unix-ms reading
    // bracketed by shared-log `mono_ms` bounds, so live fixtures can
    // project wall-clock pauses onto the mono basis (and must error
    // when it is absent instead of guessing). Off-trace rows carry no
    // calibration and no clock is sampled.
    if trace && let Some((lo, unix_ms, hi)) = super::trace::wall_clock_calibration() {
        tile_start["clock_calibration"] = serde_json::json!({
            "unix_ms": unix_ms,
            "mono_ms_lo": lo,
            "mono_ms_hi": hi,
        });
    }
    log_json_at(&log_path, tile_start);
    // Hooks on this thread; this thread pumps messages, so foreground,
    // move/size, create/destroy (and trace-only switch)
    // callbacks run here with unchanged ordering and epoch semantics.
    // Locationchange and window-scoped SHOW/HIDE are deliberately NOT
    // owner-global ranges here: single-purpose hooks run on cheap
    // dedicated pump threads (below), stashing edges privately for
    // promotion at owner pump/drain boundaries only. The `extern`
    // trampolines live in `crate::ffi`; the safe sinks carry the
    // unchanged queue policy. Guards unhook on drop, so a failed
    // install cleans up by returning.
    crate::ffi::set_win_event_sink(if trace {
        std::sync::Arc::new(super::observe::JourneyEventSink)
    } else {
        std::sync::Arc::new(LoopEventSink)
    });
    // Dedicated location pump, installed and handshake-confirmed inside
    // `LocationPump::start` before any owner hook, read, or dispatch
    // below: the pump thread installs the single location-only hook and
    // `start` returns `None` (after failure cleanup on that thread) on
    // spawn or install failure, and the owner refuses the run exactly
    // like a failed owner hook (a pure external move or a fullscreen
    // resize may have no other wake). The sink is owned by the pump
    // thread (thread-local there, dropped with it) and signals the
    // coalesced auto-reset wake after each inboxed edge; `run_loop`
    // promotes this run's inbox once per turn, immediately before
    // the consuming drain.
    let location_wake = crate::ffi::create_auto_reset_event()
        .map(Arc::new)
        .ok_or_else(|| err("error: location wake creation failed"))?;
    let location_sink = Arc::new(super::observe::LocationEventSink::new(
        location_wake.clone(),
        trace,
    ));
    let mut location_pump = crate::ffi::LocationPump::start(location_sink.clone(), location_wake)
        .ok_or_else(|| err("error: location pump start failed"))?;
    // Dedicated visibility pump, installed and handshake-confirmed
    // inside `VisibilityPump::start` before any owner hook, read, or
    // dispatch below (same position as the location pump): the pump
    // thread installs the single visibility-only hook and `start`
    // returns `None` (after failure cleanup on that thread) on spawn
    // or install failure, and the owner refuses the run exactly like
    // a failed hook (a pure external show/hide may have no other
    // wake). The sink is owned by the pump thread (thread-local
    // there, dropped with it) and signals the coalesced auto-reset
    // wake after each inboxed edge; `run_loop` promotes this run's
    // inbox once per turn, immediately before the consuming drain.
    // Neither the wait nor this promotion ever pumps owner messages:
    // a side-thread visibility edge can never abort sibling writes
    // mid-batch through the hook-pending guard.
    let visibility_wake = crate::ffi::create_auto_reset_event()
        .map(Arc::new)
        .ok_or_else(|| err("error: visibility wake creation failed"))?;
    let visibility_sink = Arc::new(super::observe::VisibilityEventSink::new(
        visibility_wake.clone(),
        trace,
    ));
    let mut visibility_pump =
        crate::ffi::VisibilityPump::start(visibility_sink.clone(), visibility_wake)
            .ok_or_else(|| err("error: visibility pump start failed"))?;
    // Install the real sink as the durable batch waiter seam: batch
    // settlements read its generation and wait on its wake without
    // ever pumping owner messages or promoting the inbox mid-apply.
    {
        let waiter: std::sync::Arc<dyn crate::product_hide::sys::BatchVisibilityWaiter> =
            visibility_sink.clone();
        state.world.set_vis_waiter(Some(waiter));
    }
    // Trace-only Alt-Tab journey capture: SWITCHSTART/SWITCHEND ride the
    // same out-of-context pumped feed (no new input path, no timers or
    // retries); recording only, never core/focus/memory/attribution. The
    // flag gates the callback push and the drain log; off (default) adds
    // no hook, no callback work, and no drain work.
    super::observe::set_switch_diag_enabled(trace);
    let hooks = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        // Desktop-switch landmark (lock/UAC/virtual-desktop change):
        // latches recovery on the owner thread, consumed next turn.
        (EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH),
        (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
        (EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY),
    ]
    .into_iter()
    .chain(super::observe::switch_hook_range(trace))
    .map(|(min, max)| crate::ffi::install_win_event_hook(min, max))
    .collect::<Option<Vec<_>>>();
    let Some(hooks) = hooks else {
        state.world.set_vis_waiter(None);
        return Err(err("error: SetWinEventHook failed"));
    };
    // Pid-scoped taskbar hooks: the OS
    // delivers only the live Explorer identity here, so game and app
    // windows never reach the taskbar queue. The owner drain then validates
    // each edge against the taskbar window subtree, so ordinary File
    // Explorer traffic never invalidates anchors. The scope refreshes on
    // the rediscovery broadcast below; install failure degrades to
    // broadcast/topology invalidation.
    let initial_scope = crate::pager_sys::primary_taskbar_pid();
    state.pager_hook_pid = initial_scope;
    let mut taskbar_hooks = super::pager_host::install_taskbar_hooks(initial_scope);
    // Any missing band (failed or partial install, partial sets never stand)
    // logs once here; the next broadcast retries a coherent full scope.
    if initial_scope.is_some()
        && taskbar_hooks.len() < super::pager_host::taskbar_hook_ranges().len()
    {
        log_json_at(
            &log_path,
            serde_json::json!({"event":"taskbar-hook","outcome":"unavailable"}),
        );
    }
    // Owner-owned notification tray. Created after the hooks so no hook-failure
    // early return can leak it, and RAII `Drop` covers every later path.
    // Creation failure degrades to tray-less tiling, never a refused run.
    // The hidden owner window rides the loop-thread pump below, so its
    // TaskbarCreated and tray callbacks dispatch on this same thread. The
    // conflict projection uses the effective runtime keyboard policy
    // (takeover off passes everything through, so nothing warns; the Win+L
    // opt-in follows the runtime allow_win_l) over the CLI-overridden
    // settings base.
    let mut tray: Option<crate::tray_sys::TrayOwner> = {
        let (conflict_empty, settings_status) = match state.settings_live.as_ref() {
            Some(live) => (
                // Startup seeding is chord-driven (unknown cached facts): the
                // gaming worker below refreshes on its own pass and the pump
                // re-evaluates with cached facts from the first intake.
                crate::gaming::tray_warning_conflicts(
                    &live.settings,
                    state.keyboard.takeover,
                    state.keyboard.allow_win_l,
                    &crate::gaming::GamingSnapshot::unknown(),
                )
                .is_empty(),
                live.status.clone(),
            ),
            None => (true, "saved:unknown".to_owned()),
        };
        // Session-only workspace toggle: the menu carries its rendered
        // opaque scope, the owner loop drains it once on its pump via
        // `take_toggle_request` and verifies it below. The pager select
        // carries its rendered output+workspace the same way (drained once
        // via `take_select_request` by the tick poll). Default picks persist
        // through the settings file (normal owner).
        let toggle = Arc::new(Mutex::new(None::<crate::tray::ToggleScope>));
        let select = Arc::new(Mutex::new(None::<crate::tray_pager::SelectScope>));
        // Stop-aware menu tracking: the modal track blocks this loop's pump,
        // so the menu thread observes the exact-owner stop file itself on a
        // 50 ms window timer and cancels via `EndMenu`. Same file plus match
        // predicate the loop polls below, so no ownership change. Read errors
        // poll false (never cancel on I/O noise); the loop's own check still
        // reports them.
        let menu_stop_dir = dir.to_path_buf();
        let menu_stop_creation = me.process_creation.clone();
        let menu_stop_poll: Option<Arc<dyn Fn() -> bool + Send + Sync>> =
            Some(Arc::new(move || {
                match read_control_request(&menu_stop_dir.join(crate::lifecycle::STOP_REQUEST_FILE))
                {
                    ControlRequestRead::Body(text) => {
                        crate::lifecycle::stop_request_matches(&text, &menu_stop_creation)
                    }
                    _ => false,
                }
            }));
        match crate::tray_sys::TrayOwner::create(
            conflict_empty,
            &settings_status,
            Some(log_path.clone()),
            &toggle,
            &select,
            state.settings_dir.clone(),
            menu_stop_poll,
        ) {
            Ok(owner) => Some(owner),
            Err(error) => {
                log_json_at(
                    &log_path,
                    serde_json::json!({"event":"tray-unavailable","cause": error.to_string()}),
                );
                None
            }
        }
    };
    // Read-only gaming detection: cached Xbox/Game Bar facts seed
    // one startup pass on a detached worker (at most one in flight, never
    // waited on), then re-arm on settings changes plus a bounded interval
    // inside `pump_intake`. Completed lines queue in the monitor and drain
    // onto the owner log on the pump below (the worker never writes the
    // log); probe/spawn failures keep conservative unknown facts and never
    // stop tiling. Only categorical source/outcome/state reaches the log,
    // never raw values or inventories.
    let mut gaming: Option<crate::gaming::GamingMonitor> = {
        let monitor = crate::gaming::GamingMonitor::new(std::sync::Arc::new(
            crate::tray_sys::gaming::probe_all,
        ));
        monitor.request_refresh(crate::gaming::RefreshReason::Startup);
        monitor.sync_revision(
            state
                .settings_live
                .as_ref()
                .map(|live| live.settings.revision),
        );
        Some(monitor)
    };
    bridges::start_bridges(&mut state, &log_path);
    let deadline = seconds.map(|s| Instant::now() + Duration::from_secs(s));
    // Event-driven file wakes: one directory watch over the ledger dir
    // (stop plus workspace/resize requests) and one over the settings dir,
    // deduped when both name the same directory. The files themselves are
    // still polled and validated by the existing paths; these handles only
    // wake the wait. Setup failure degrades to a bounded poll with an
    // explicit reason (never a wedge, never a spin); setup retries on
    // every degraded wake.
    //
    // The ledger watch carries file-name events only: every request file
    // is published atomically, so a signaled rename always exposes
    // complete content, while the owner's own per-turn trace-log appends
    // (content-only) never wake it. When the settings dir is the ledger
    // dir, the ledger watch keeps the full mask instead: external
    // in-place settings edits have no rename to catch, and that shared
    // configuration accepts the log self-wakes to keep them prompt.
    let settings_same_dir = state.settings_dir.as_ref().is_some_and(|d| d == dir);
    let mut ledger_watch = if settings_same_dir {
        DirWatch::watched(dir)
    } else {
        DirWatch::watched_names(dir)
    };
    if ledger_watch.is_none() {
        log_json_at(
            &log_path,
            serde_json::json!({"event":"dir-watch","dir":"ledger","outcome":"degraded-poll","retry_ms": DEGRADED_POLL_MS}),
        );
    }
    let settings_same_dir = state.settings_dir.as_ref().is_some_and(|d| d == dir);
    let mut settings_watch = if state.settings_dir.is_none() || settings_same_dir {
        if settings_same_dir {
            log_json_at(
                &log_path,
                serde_json::json!({"event":"dir-watch","dir":"settings","outcome":"deduped-ledger"}),
            );
        }
        None
    } else {
        let watched = state
            .settings_dir
            .as_ref()
            .and_then(|d| DirWatch::watched(d));
        if watched.is_none() {
            log_json_at(
                &log_path,
                serde_json::json!({"event":"dir-watch","dir":"settings","outcome":"degraded-poll","retry_ms": DEGRADED_POLL_MS}),
            );
        }
        watched
    };
    // Async gaming completion wake: the worker signals this auto-reset
    // event after every pass (same pattern as the input/render wakes), so
    // queued categorical lines drain promptly instead of stranding behind
    // an idle wait. Bursts coalesce; the interval deadline below still
    // bounds the Settings-made external-change cadence. The closure owns a
    // shared clone of the event: the detached worker may complete after
    // owner teardown, and the handle must stay valid until the last clone
    // drops (never a use-after-close on a reused HANDLE value). Shutdown
    // also detaches the hint below.
    let gaming_wake: Option<Arc<OwnedHandle>> = crate::ffi::create_auto_reset_event().map(Arc::new);
    if let (Some(monitor), Some(wake)) = (gaming.as_ref(), gaming_wake.as_ref()) {
        let owned = Arc::clone(wake);
        monitor.set_completion_notify(Some(Arc::new(move || {
            crate::ffi::signal_event(&owned);
        })));
    } else if gaming.is_some() {
        log_json_at(
            &log_path,
            serde_json::json!({"event":"gaming-wake","outcome":"degraded-interval-only"}),
        );
    }
    // Windowless monitor fallback cadence (tray-less runs only): display
    // broadcasts flag a monitor re-read through the owner windows, so only
    // runs with no top-level window keep a bounded monitor poll.
    let mut monitor_last = Instant::now();
    // Trace-only pump-waits reporting throttle (trace runs only): elapsed
    // time only, never a wait deadline. A due throttle emits on the next
    // naturally occurring owner turn; quiet runs flush one final read-only
    // summary at clean loop exit instead of waking for it.
    let mut trace_last = Instant::now();
    // Trace-only health window (input ages plus owner work):
    // plain local, never shared across threads. Each loop iteration lends
    // it to its `OwnerWorkGuard` for the turn; the pending end-of-run
    // summary flushes after the loop below. Untouched (and unborrowed)
    // when tracing is off, so default runs pay nothing here.
    let mut health = Health::new();
    // Trace-only outer-wait return counts (outer product wait only;
    // focus/proof `pump_wait` calls never touch these). `waits` counts
    // outer returns, `ack_only` the ack-only subset that returns early
    // before maintenance, and the reason hits count `WaitWake` flags
    // per return (combinations possible: ack plus messages is common, so
    // reason hits can exceed `waits`). Native wait returns only, never
    // thread context switches. Counted only when tracing so default runs
    // pay no counter work. Declared outside the loop closure so the
    // clean-exit flush below can report the accumulated split even for
    // runs that never saw a monitor event.
    let mut ow_counts = OwnerWaitCounts::default();
    let control = match super::control_product::ProductControl::bind(&log_path) {
        Ok(control) => Some(control),
        Err(_) => {
            log_path.append_routine_json(&serde_json::json!({
                "event": "control-pipe",
                "outcome": "unavailable",
            }));
            None
        }
    };
    let result = (|| -> Result<()> {
        let fulls = monitor_fulls(&areas);
        // Mouse prevention is deferred until an actual active tick or resume:
        // an initial fullscreen must not disable only to immediately restore.
        // The first active tick, resume, or work-area change drives the
        // effect; teardown and crash restore keep the lease-held guarantee.
        let mut snap_primed = false;
        // Fullscreen guard applies before the initial tick as well.
        // Verified managed overlays bypass like a managed maximize. A
        // limited unmanageable fullscreen still reconciles other windows
        // (foreground excluded per write, focus off, no admission or
        // un-maximize) while overlays stay hidden.
        let (initial_suspend, initial_fg) = suspend_limited(&mut state, me, &fulls);
        let initial_limited = is_limited_fullscreen(&initial_suspend) && initial_fg != 0;
        // Raw Input source starts in the already-decided suspend mode,
        // after the initial fullscreen guard but before the initial
        // reconcile can report pointer activity: a run that starts under a
        // game never registers, and a run that starts active starts the
        // side thread before the first wait. Registration is applied
        // asynchronously on that thread, so the witness can be `None` until
        // it completes; no later duplicate configure is needed. Proof paths
        // carry no live settings and never start it.
        {
            let (ffc_on, warp_on) = super::run_loop_tick::cursor_modes(&state);
            state.cursor_wake.configure(
                ffc_on,
                warp_on,
                0,
                initial_suspend.veto.block,
                Instant::now(),
            );
            if let Some(diag) = state.cursor_wake.take_diag() {
                log_json_at(
                    &log_path,
                    serde_json::json!({"event":"raw-pointer","op":diag.op,"ok":diag.ok}),
                );
            }
        }
        // Async terminal latch raced in during setup (console handler
        // thread): skip the initial reconcile writes; the teardown
        // after the loop closure owns the already-installed guards.
        if crate::tray_sys::terminal_stop_requested() {
            return Ok(());
        }
        if initial_suspend.veto.block {
            state.suspended = true;
            location_sink.set_snapshot_suspended(true);
            state.suspended_limited = initial_limited;
            state.snap_advance = None;
            state.suspend_started = Some(Instant::now());
            log_json_at(
                &log_path,
                serde_json::json!({"event":"suspend","tick":state.tick,"cause":"fullscreen-foreground","mode":if initial_limited {"limited"} else {"full"}}),
            );
            if snap_want {
                snap_suspend(&log_path, me, store);
            }
            if initial_limited {
                reconcile_limited_tick(&mut state, me, store, dir, &fulls, &areas, initial_fg);
            }
            hide_border(&mut state, "suspended");
            hide_underlay(&mut state, "suspended");
            hide_preview(&mut state, "suspended");
        } else {
            if !areas
                .iter()
                .any(|a| tiling_domain_bounds_with(a.work, state.outer_gap).is_some())
            {
                return Err(err("error: work area cannot carry outer gap"));
            }
            if snap_want {
                snap_resume(&log_path, me, store);
                snap_primed = true;
            }
            reconcile_tick(&mut state, me, store, dir, &fulls, &areas);
            refresh_active_border(&mut state, me, &fulls);
            refresh_group_underlay(&mut state, me, store, dir, &fulls, &areas);
        }
        // Trace-only owner-work sequence: counted only when tracing so
        // default runs pay no timer/counter work.
        let mut owner_seq: u64 = 0;
        // Bounded backoff after a tick that owed a hint observation but
        // entered no world tick (enumeration failure): the consumed
        // completion signal must not re-stage a zero-timeout collect
        // every pass. Armed in `HINT_OBSERVE_BACKOFF_MS` steps while
        // results remain; cleared once a collect enters a world tick
        // or the results drain.
        let mut hint_observe_backoff_until: Option<Instant> = None;
        // Last observed pump turn/offer counts for change-only input
        // observations: a fresh turn (or batch/drop) samples the slot
        // once; an unchanged diag is never resampled. No per-turn file
        // writes: observations aggregate, only throttled outliers and
        // window summaries log.
        let mut trace_last_turns: u64 = 0;
        let mut trace_last_offers: u64 = 0;
        loop {
            // Single clean-exit attribution point: the loop historically
            // returned identically for all causes, so a clean
            // `run-end stopped` could not name its initiator. Evaluate the
            // same four predicates in the same order and log the winning
            // cause (`stop-file` exact-owner request, `tray-stop` tray Stop
            // pick, latched terminal session/quit/console token,
            // `deadline` bounded-run expiry) before returning. The
            // cause token carries no paths, ids, or window content.
            let file_stop = stop_requested(dir, me)?;
            let tray_stop = tray.as_ref().is_some_and(|t| t.stop_requested());
            let session_stop = crate::tray_sys::terminal_stop_token();
            let expired = deadline.is_some_and(|end| Instant::now() >= end);
            if let Some(cause) = loop_exit_cause(file_stop, tray_stop, session_stop, expired) {
                log_json_at(
                    &log_path,
                    serde_json::json!({"event":"loop-exit","cause": cause}),
                );
                return Ok(());
            }
            // Same-thread pre-drain: hook callbacks, tray picks, and overlay
            // clicks dispatched here stage work on this thread. Anything
            // staged skips the block below with a zero-timeout collect, so
            // no same-thread wake ever strands behind an idle wait. The
            // blocking wait itself stays atomic (queue plus handles), so no
            // cross-thread wake is lost either.
            // Trace-only journey publish: last assigned command sequence
            // (`0` before the first dispatch) plus core revision, sampled
            // before any callback below fires.
            if state.trace && super::observe::switch_diag_enabled() {
                super::observe::publish_journey_snapshot(
                    state.world.next_command_seq().saturating_sub(1),
                    state.world.engine().state_revision(),
                );
            }
            let pre_messages = drain_owner_messages();
            // Terminal observed in the pre-drain (a confirmed session
            // end or quit dispatched there, or a console latch raced
            // in): the loop head exits next pass; never wait or tick
            // past a known terminal signal.
            if crate::tray_sys::terminal_stop_requested() {
                continue;
            }
            // First staged predicate in the original order (dirty pager
            // work armed by the previous tick or by an applied reply
            // revision must not strand behind an infinite idle wait; the
            // predicate mirrors the sync gate, so parked/retry states
            // stay idle). One short-circuit classification selects the
            // wait exactly as the boolean predicate did; the token rides
            // the trace row only. `wait_now` is the single instant
            // shared by this classification and the deadline scan
            // below: a hint deadline expiring between two separate
            // reads would stage in neither and arm in neither, sleeping
            // past its due tick indefinitely.
            let wait_now = Instant::now();
            let staged_source = super::run_loop_wait::staged_source_with_hint(
                &state,
                &tray,
                pre_messages,
                &areas,
                hint_observe_backoff_until,
                wait_now,
            );
            let staged = staged_source.is_some()
                // Race-safe visibility pending check: the shared
                // auto-reset wake may already have been consumed by
                // this turn's settlement after promotion, leaving
                // private edges stranded behind an infinite outer
                // wait. A pending-but-unpromoted inbox (or a
                // generation past the promoted marker) forces an
                // immediate zero-timeout collect; a producer
                // dispatching after this check signals the wake,
                // which the selected wait then observes at once.
                // Never promotes here: promotion stays at the outer
                // drain boundary below.
                || visibility_sink.has_pending_edges();
            // Event-driven wait: infinite at healthy idle; otherwise the
            // minimum over the armed deadlines (retries, restore, gaming,
            // monitor fallback, bounded run, open-gesture sampling,
            // degraded watch poll). Staged same-thread work skips deadline
            // selection entirely with a zero request, as before. Trace
            // reporting never arms the wait: its throttle rides naturally
            // occurring turns only. Extra handles carry the directory
            // watches plus the async completion wakes.
            //
            // Single deadline scan: the non-staged branch selects once and
            // reuses the cause/duration for trace bookkeeping. Diagnostic
            // construction is trace-gated; non-trace runs pay no selection
            // beyond the wait itself.
            let mut wait_diag: Option<OwnerWaitDiag> = None;
            // Selected deadline cause (`None` for staged collects), kept
            // for the open-gesture sampling promotion gate after the wait.
            let mut selected_source: Option<OwnerWaitSource> = None;
            let timeout = if staged {
                if state.trace {
                    wait_diag = Some(OwnerWaitDiag {
                        staged: true,
                        staged_source,
                        source: OwnerWaitSource::Staged,
                        requested_ms: 0,
                        elapsed_ms: 0,
                        already_due: false,
                    });
                }
                0
            } else {
                let deadlines = OwnerDeadlines {
                    restore_until: state.restore_wake.as_ref().map(|wake| wake.until),
                    pending_until: state
                        .render_bridge
                        .as_ref()
                        .and_then(|bridge| bridge.pending.as_ref())
                        .map(|pending| pending.deadline),
                    pager_maintenance_at: if state.pager_suppress_last.is_none() {
                        state
                            .pager_overlays
                            .as_ref()
                            .and_then(|overlays| overlays.maintenance_due_at())
                    } else {
                        None
                    },
                    pager_retry_at: state.pager_retry_at,
                    pager_icon_retry_at: state.pager_icon_retry_at,
                    hint_retry_at: if super::run_loop_wait::hint_collection_blocked(&state) {
                        None
                    } else {
                        super::rows::hint_retry_at(&state).filter(|at| *at > wait_now)
                    },
                    hint_observe_backoff_until: if super::run_loop_wait::hint_collection_blocked(
                        &state,
                    ) {
                        None
                    } else {
                        hint_observe_backoff_until.filter(|until| *until > wait_now)
                    },
                    gaming_due_at: gaming.as_ref().and_then(|m| m.interval_due_at()),
                    monitor_due_at: if tray.is_none() {
                        monitor_last.checked_add(Duration::from_secs(MONITOR_FALLBACK_SECS))
                    } else {
                        None
                    },
                    run_end: deadline,
                    gesture_open: gesture_sampling_open(&state),
                    degraded_poll: ledger_watch.is_none()
                        || (state.settings_dir.is_some()
                            && !settings_same_dir
                            && settings_watch.is_none()),
                };
                let sel = owner_deadline_source(wait_now, &deadlines);
                selected_source = Some(sel.source);
                if state.trace {
                    wait_diag = Some(OwnerWaitDiag {
                        staged: false,
                        staged_source,
                        source: sel.source,
                        requested_ms: sel.requested_ms,
                        elapsed_ms: 0,
                        already_due: sel.already_due,
                    });
                }
                sel.requested_ms
            };
            // Wait capacity: input + ack are the 2 reserved handles;
            // the extras are ledger, settings, pager icon, gaming,
            // console wake, cursor, location, visibility, control, and
            // hint completion (10), exactly filling the set — inside
            // the pump's 16-handle cap with room to spare. Every
            // append is bounds-guarded so a full house can never
            // write past.
            let mut extras = [std::ptr::null_mut(); 10];
            let mut extra_count: usize = 0;
            if let Some(watch) = ledger_watch.as_ref() {
                extras[extra_count] = watch.raw();
                extra_count += 1;
            }
            if let Some(watch) = settings_watch.as_ref() {
                extras[extra_count] = watch.raw();
                extra_count += 1;
            }
            if let Some(handle) = state
                .pager_icon_service
                .as_ref()
                .and_then(|service| service.completion_handle())
            {
                extras[extra_count] = handle.as_handle().as_raw_handle();
                extra_count += 1;
            }
            if extra_count < extras.len()
                && let Some(wake) = gaming_wake.as_ref()
            {
                extras[extra_count] = wake.as_handle().as_raw_handle();
                extra_count += 1;
            }
            // Console-control wake: the handler latches the stop and
            // signals this event, so a healthy infinite idle wait
            // returns at once instead of stranding behind the signal.
            // Appended as an extra, so the signal is a full-turn notify
            // and the loop head exits on the latched cause.
            if extra_count < extras.len()
                && let Some(wake) = console_wake.as_ref()
            {
                use std::os::windows::io::AsHandle as _;
                extras[extra_count] = wake.as_handle().as_raw_handle();
                extra_count += 1;
            }
            // Dedicated focus-follows-cursor notification: one pending wake
            // at a time, appended as an extra so a signaled handle is a
            // full-turn `notify` and never replaces input/render wakes.
            if extra_count < extras.len()
                && let Some(wake) = state.cursor_wake.owner_event()
            {
                extras[extra_count] = wake;
                extra_count += 1;
            }
            // Dedicated location-pump wake: one coalesced pending wake
            // at a time, appended as an extra so a signaled handle is a
            // full-turn `notify` and never replaces input/render wakes.
            // The stashed edges themselves promote only at the outer
            // pump/drain boundaries around this wait.
            if extra_count < extras.len() {
                extras[extra_count] = location_pump.owner_raw();
                extra_count += 1;
            }
            // Dedicated visibility-pump wake: one coalesced pending
            // wake at a time, appended as an extra so a signaled
            // handle is a full-turn `notify` and never replaces
            // input/render wakes. The stashed edges themselves
            // promote only at the outer pump/drain boundaries around
            // this wait.
            if extra_count < extras.len() {
                extras[extra_count] = visibility_pump.owner_raw();
                extra_count += 1;
            }
            if extra_count < extras.len()
                && let Some(control) = &control
            {
                extras[extra_count] = control.wake().as_handle().as_raw_handle();
                extra_count += 1;
            }
            // Hint-query completion (pager-icon precedent): appended
            // as an extra so the signaled event is a full-turn notify
            // whose observation merges results before publishing.
            // Only the signal is consumed by the wait; results are
            // taken solely on tick paths that observe.
            if extra_count < extras.len()
                && let Some(worker) = state.hint_worker.as_ref()
            {
                extras[extra_count] = worker.completion_handle().as_handle().as_raw_handle();
                extra_count += 1;
            }
            // Trace-only wait-duration sample for early-vs-genuine timeout
            // attribution: two clock reads around the blocking wait, skipped
            // entirely when tracing is off.
            let wait_t0 = if state.trace {
                Some(Instant::now())
            } else {
                None
            };
            let mut wait = pump_wait_with_intent(
                timeout,
                state
                    .input_bridge
                    .as_ref()
                    .and_then(|bridge| bridge.channels.intent_wake()),
                state
                    .render_bridge
                    .as_ref()
                    .and_then(|bridge| bridge.handle.as_ref())
                    .map(|handle| handle.ack_wake()),
                &extras[..extra_count],
            );
            // Pre-drain traffic counts as a message wake: it was dispatched,
            // so this turn does full owner work like the post-drain below.
            wait.message |= pre_messages;
            // Terminal known after the wait (its post-drain dispatched
            // a confirmed end/quit, or the console wake signaled): the
            // loop head exits next pass; skip rearm, drain, and every
            // write stage of this turn.
            if crate::tray_sys::terminal_stop_requested() {
                continue;
            }
            // Only a genuine expiry of the selected gesture deadline may
            // promote the open-gesture sample in the tick: staged collects
            // and other wakes reach the preview through their own edges.
            let gesture_expired =
                super::run_loop_wait::gesture_deadline_expired(selected_source, wait);
            let wait_elapsed_ms: u64 = wait_t0
                .map(|t0| t0.elapsed().as_millis().min(u128::from(u64::MAX)) as u64)
                .unwrap_or(0);
            // Race-safe rearm BEFORE any file inspection: changes concurrent
            // with the inspection below re-signal and return the next wait
            // immediately instead of being lost. A broken watch degrades to
            // the bounded poll (logged once per transition); setup retries
            // on every degraded turn.
            if let Some(watch) = ledger_watch.as_ref()
                && !watch.rearm()
            {
                ledger_watch = None;
                log_json_at(
                    &log_path,
                    serde_json::json!({"event":"dir-watch","dir":"ledger","outcome":"degraded-poll","retry_ms": DEGRADED_POLL_MS}),
                );
            }
            if let Some(watch) = settings_watch.as_ref()
                && !watch.rearm()
            {
                settings_watch = None;
                log_json_at(
                    &log_path,
                    serde_json::json!({"event":"dir-watch","dir":"settings","outcome":"degraded-poll","retry_ms": DEGRADED_POLL_MS}),
                );
            }
            if ledger_watch.is_none()
                && let Some(watched) = (if settings_same_dir {
                    DirWatch::watched(dir)
                } else {
                    DirWatch::watched_names(dir)
                })
            {
                ledger_watch = Some(watched);
                log_json_at(
                    &log_path,
                    serde_json::json!({"event":"dir-watch","dir":"ledger","outcome":"armed"}),
                );
            }
            if settings_watch.is_none()
                && !settings_same_dir
                && let Some(settings_dir) = state.settings_dir.clone()
                && let Some(watched) = DirWatch::watched(&settings_dir)
            {
                settings_watch = Some(watched);
                log_json_at(
                    &log_path,
                    serde_json::json!({"event":"dir-watch","dir":"settings","outcome":"armed"}),
                );
            }
            // Trace-only owner-work clock starts here: `busy_us` excludes the
            // wait above plus callbacks delivered inside it. Scoped to this
            // iteration so every `continue`/error path below still samples.
            // Outer-wait return accounting lives here too (trace-only): one
            // `ow_waits` per outer return plus one hit per set `WaitWake`
            // flag. The ack-only subset increments later at the early return,
            // once hook events are known.
            let mut owner_work = OwnerWorkGuard::begin(
                state.trace,
                &log_path,
                owner_seq,
                state.tick,
                if state.trace { Some(&mut health) } else { None },
            );
            if state.trace {
                owner_seq = owner_seq.saturating_add(1);
                if let Some(diag) = wait_diag.as_mut() {
                    diag.elapsed_ms = wait_elapsed_ms;
                    ow_counts.note_wait(wait, *diag);
                }
            }
            // Sole location and visibility promotion point: this
            // run's sink inboxes promote into the owner queue once,
            // immediately before the consuming drain (never in
            // generic pre/post pumps or the hook-pending guard), so a
            // side-thread edge cannot abort sibling writes mid-batch.
            // Ordering is per-batch: the promoted batches append
            // behind already-queued owner edges, preserving order
            // within each side.
            location_sink.promote_inbox();
            visibility_sink.promote_inbox();
            let drain = drain_hook_edges(&mut state, me, &log_path);
            // The drain strictly precedes observation and apply with no
            // message pump between, so every preserved foreground edge
            // predates the pass's focus setter: entry processing can never
            // meet a stale queued edge against a newer in-flight.
            if state.trace
                && let Some(diag) = wait_diag
            {
                if super::run_loop_wait::suppress_wake_detail(wait, &diag, &drain) {
                    ow_counts.note_suppressed_detail();
                } else {
                    super::run_loop_wait::log_wake_attribution(
                        &state, wait, diag, &drain, &log_path,
                    );
                }
            }
            // Any drained foreground edge (including a null-foreground
            // transition counted only in `kind_foreground`) forces
            // singleton cuts this turn: presses never merge across a
            // focus change drained in the same turn.
            let foreground_drained = super::run_loop_wait::foreground_drained(&drain);
            state.world.push_foreground_drain(
                drain.foreground,
                drain.foreground_detail,
                drain.foreground_omitted,
            );
            // Hook-drain wake covers any consumed non-overlay hook edge
            // (foreground, visibility, taskbar, movesize): only such work
            // owes the post-command observation below.
            let hook_drain_woke = drain.woke;
            // A foreground identity/geometry edge dirties the pager gate
            // (fullscreen/elevation may have changed) and the presentation
            // (focus/geometry attribution). The same pump's intake consumes
            // both from cached facts; no read happens here.
            if drain.pager_edge {
                state.pager_gate_dirty = true;
                state.pager_present_dirty = true;
            }
            let mut woke = drain.woke;
            // No take_wake probe: the location wake handle rides the
            // outer wait's handle set, so an edge inboxed after the
            // promotion above signaled that auto-reset handle and the
            // next wait returns at once; its inbox then promotes at
            // the next turn's pre-drain point. No stranded edge, and
            // no duplicate turn from a consumed probe.
            // Trace-only batch breakdown for the owner-work sample; default
            // runs skip the counting.
            let ow_batch_total: u64 = drain.batch_total;
            let ow_wakes: u64 = drain.wakes;
            let ow_starts: u64 = drain.starts;
            let ow_ends: u64 = drain.ends;
            // Ack accounting runs on every turn (cheap: three mutex takes
            // plus the bounded failure drain), then the pending finish is
            // serviced from the ack state with no blocking wait.
            drain_render_failures(&mut state);
            poll_render_acks(&mut state, Instant::now());
            // A terminal latch raced in after the post-wait check
            // (console handler thread) abandons the pending-drop write
            // stage: no fresh native writes once terminal is known.
            if crate::tray_sys::terminal_stop_requested() {
                continue;
            }
            service_pending_drop(&mut state, me, store, dir, &fulls, &areas);
            // Accent-only wake: a Personalization broadcast reached a
            // renderer or loop-thread window while the owner slept (no
            // ack payload, no input, no message on this thread). Promote
            // to a full refresh turn so `refresh_active_border` reposts
            // from fresh observation with all foreground/game safety
            // fences intact; an unchanged version leaves ack-only turns
            // untouched. Never fakes an ack, never replays a stale frame.
            if crate::active_border::accent_version_moved(
                &mut state.accent_seen,
                crate::ffi::accent_version(),
            ) {
                woke = true;
            }
            // Ack-only turns (renderer ack with no input, message,
            // notification, timeout, or hook-callback event) loop here without
            // reposting frames, reconciling, polling settings, or touching
            // input: an ack alone never triggers owner work, so the ack wake
            // cannot feed back into a post/ack/post loop. Hook events above
            // force a full turn, so no input starves; armed deadlines wake
            // with a genuine timeout, and the pending finish above still
            // completes with no added latency.
            if !(wait.full_turn() || woke) {
                if state.trace {
                    ow_counts.note_ack_only();
                }
                continue;
            }
            let now = Instant::now();
            // Monitor re-read rides the display-broadcast dirty flag plus
            // the windowless fallback below; hook/intent/file wakes cannot
            // change topology, so they skip the enumeration. Trace
            // reporting rides no deadline of its own: past this point
            // every iteration is a natural full turn (ack-only already
            // continued above), so a due throttle emits on whatever work
            // woke the loop, independent of any monitor check.
            let monitor_check = take_monitor_dirty()
                || (tray.is_none()
                    && now.duration_since(monitor_last).as_secs() >= MONITOR_FALLBACK_SECS);
            if monitor_check {
                monitor_last = now;
            }
            let trace_emit =
                state.trace && now.duration_since(trace_last).as_secs() >= TRACE_REPORT_SECS;
            if trace_emit {
                trace_last = now;
            }
            // Single consumption point for the native rediscovery
            // broadcast: the pager sync folds it into the stale-anchor
            // flag, and the scope refresh below re-resolves Explorer
            // identity on this same turn. The durable tray owner forwards
            // its own `TaskbarCreated` here too, so this fires even with
            // no pager windows alive to receive the broadcast.
            let primary_had = state.pager_primary.is_some();
            let rediscovered = crate::pager_sys::take_rediscover();
            // Last boundary before intake/tick writes (tray sync,
            // settings application, actuation): a terminal latched at
            // any earlier stage of this turn exits at the loop head
            // instead of sending those fresh writes.
            if crate::tray_sys::terminal_stop_requested() {
                continue;
            }
            let Intake {
                woke: woke_out,
                events: snap_events,
                foreground_drained: intake_foreground_drained,
            } = pump_intake(
                &mut state,
                me,
                dir,
                store,
                &fulls,
                &areas,
                &log_path,
                &mut owner_work,
                now,
                &mut snap_want,
                &mut tray,
                &mut gaming,
                control.as_ref(),
                &mut trace_last_turns,
                &mut trace_last_offers,
                woke,
                rediscovered,
                foreground_drained,
            );
            woke = woke_out;
            // Pre-tick suspend value: the tick below owns the
            // suspend/resume transition, observed after the call.
            let was_suspended = state.suspended;
            let obs_before_tick = state.world.current_obs();
            let tick_flow = run_active_tick(
                &mut state,
                me,
                dir,
                store,
                &mut areas,
                &mut monitor,
                &mut monitor_count,
                now,
                monitor_check,
                trace_emit,
                woke,
                hook_drain_woke,
                gesture_expired,
                &log_path,
                &mut owner_work,
                &ow_counts,
                snap_want,
                &mut snap_primed,
                ow_batch_total,
                ow_wakes,
                ow_starts,
                ow_ends,
                snap_events,
                intake_foreground_drained,
                &mut tray,
                &location_sink,
            )?;
            // Terminal latched mid-tick (nested drain dispatched a
            // confirmed end/quit, or the console handler raced in):
            // skip the taskbar hook reinstall below; the loop head
            // exits on the next pass.
            if crate::tray_sys::terminal_stop_requested() {
                continue;
            }
            // Hint-observe backoff bookkeeping (B3): a turn that owed
            // an observation (results pending OR a retry now due) but
            // entered no world tick arms the bounded backoff so the
            // next wait blocks instead of re-staging a zero-timeout
            // collect; an entered tick, a drained worker with no due
            // retry, or a blocked (suspended/mid-gesture) turn clears
            // or leaves it disarmed. Healthy idle with neither owed
            // kind arms nothing.
            {
                let now = Instant::now();
                let entered = state.world.current_obs() != obs_before_tick;
                let owes_observation = !entered
                    && !super::run_loop_wait::hint_collection_blocked(&state)
                    && (state
                        .hint_worker
                        .as_ref()
                        .is_some_and(|worker| worker.has_results())
                        || super::rows::hint_retry_at(&state).is_some_and(|at| at <= now));
                if !owes_observation {
                    hint_observe_backoff_until = None;
                } else if matches!(tick_flow, TickFlow::Done)
                    && hint_observe_backoff_until.is_none_or(|until| until <= now)
                {
                    hint_observe_backoff_until = Some(
                        now + Duration::from_millis(super::run_loop_wait::HINT_OBSERVE_BACKOFF_MS),
                    );
                }
            }
            // Keep input and the ordinary settings/apply turn ahead of
            // remote reads. A response borrows the last applied world.
            if let Some(control) = &control {
                control.service(&state, store, gaming.as_ref());
            }
            // Taskbar-scope management on the loop thread (normal owner;
            // proof installs no scope), after the tick owns the
            // suspend/resume transition: while suspended the scope drops, so
            // a suspended game owns no scoped callbacks and no queue growth
            // (the cached pid is retained, never re-resolved). On broadcast
            // or on the resume transition, re-resolve the live pid and
            // reinstall when the identity moved or the installed set is
            // incomplete; a refused install degrades to broadcast/topology
            // invalidation until the next broadcast or resume retries it.
            // Runs before the flow dispatch so every flow reaches it.
            let primary_appeared = !primary_had && state.pager_primary.is_some();
            {
                if state.suspended {
                    if !taskbar_hooks.is_empty() {
                        taskbar_hooks.clear();
                    }
                } else if rediscovered || was_suspended || primary_appeared {
                    // Late primary appearance (broadcast consumed while
                    // Explorer was gone) refreshes through the existing
                    // `pager-taskbar` appeared transition above: no polling,
                    // no timer, and no extra traffic while suspended.
                    let old_present = state.pager_hook_pid.is_some();
                    let current = crate::pager_sys::primary_taskbar_pid();
                    if super::pager_host::taskbar_reinstall_due(
                        state.pager_hook_pid,
                        current,
                        taskbar_hooks.len(),
                    ) {
                        state.pager_hook_pid = current;
                        taskbar_hooks = super::pager_host::install_taskbar_hooks(current);
                        let installed = taskbar_hooks.len();
                        let full = installed >= super::pager_host::taskbar_hook_ranges().len();
                        let outcome = if current.is_none() {
                            "cleared"
                        } else if full {
                            "reinstalled"
                        } else {
                            "unavailable"
                        };
                        log_json_at(
                            &log_path,
                            serde_json::json!({
                                "event": "taskbar-hook",
                                "outcome": outcome,
                                "old_present": old_present,
                                "new_present": current.is_some(),
                                "installed": installed,
                            }),
                        );
                    } else if rediscovered || primary_appeared {
                        log_json_at(
                            &log_path,
                            serde_json::json!({
                                "event": "taskbar-hook",
                                "outcome": "unchanged",
                                "old_present": old_present,
                                "new_present": current.is_some(),
                                "installed": taskbar_hooks.len(),
                            }),
                        );
                    }
                }
            }
            match tick_flow {
                TickFlow::Done => {}
                TickFlow::Idle | TickFlow::Suspended | TickFlow::Paused => continue,
            }
        }
    })();
    // N3: drop the hint worker immediately after the main loop exits,
    // before input/render shutdown and recovery reveal. `Drop` closes
    // the shared group (queued work retires without invoking, running
    // work discards its result via the shared closed atomic checked
    // in `query_hint` before any process open/send); never joined.
    // Ordinary per-ticket cancellation wake is unchanged.
    drop(state.hint_worker.take());
    if let Some(control) = control {
        control.shutdown();
    }
    // Detach the gaming completion hint now that the wait set is gone: a
    // delayed worker pass must not signal the torn-down event. The closure
    // owns a shared clone, so even a pass already past the detach still
    // signals a live handle harmlessly (never a use-after-close).
    if let Some(monitor) = gaming.as_ref() {
        monitor.set_completion_notify(None);
    }
    // Pending end-of-run health summary (trace-only, at most one marked
    // line per stream): retained activity below the window age still
    // reports instead of dying with the loop.
    if state.trace {
        for line in health.take_end_of_run(Instant::now()) {
            log_json_at(&log_path, line);
        }
        // Final accumulated outer-wait split (trace-only, read-only): the
        // counters rode every natural turn above, so even a run that never
        // saw a monitor event leaves one measurable line. Snapshot reads
        // only (one diag-slot lock plus renderer atomics/ack seq); no
        // drain, no wake, no actuation. Runs after stop/file-request and
        // bounded-run exits alike, before any teardown waits.
        let (input, render) = pump_waits_snapshots(&state);
        log_json_at(
            &log_path,
            pump_waits_line(&ow_counts, input, render, Some("end-of-run")),
        );
    }
    // Pending routine-frame activity flushes regardless of trace mode so
    // aggregated repaints never die with the loop.
    for line in state.render_frames.take_end_of_run(Instant::now()) {
        log_json_at(&log_path, line);
    }
    // Location pump stops after the hint worker above: signal + join unhooks on the pump
    // thread, so no side-thread edge can stash after this point. The
    // private stash then dies with the run (no promotion in teardown).
    location_pump.stop();
    // Visibility pump stops beside it: signal + join unhooks on the
    // pump thread, so no side-thread visibility edge can stash or bump
    // after this point. The private inbox then dies with the run (no
    // promotion in teardown). Clean teardown never pumps owner
    // messages to flush it.
    visibility_pump.stop();
    drop(hooks);
    // Detach the batch waiter seam right after the hooks drop: no
    // batch settlement may wait on this run's sink past teardown.
    state.world.set_vis_waiter(None);
    // Stop after unhook.
    drop(foreground_guard);
    drop(visibility_sink);
    drop(location_sink);
    // Render admission closes first: invalidate every carrier epoch (a hide
    // on each carrier bumps the shared safety epoch and drops queued Shows)
    // and signal the renderer to stop, before the input stop wait. No stale
    // show can present during the potentially 5s input shutdown, and the
    // renderer observes stop promptly through its work wake.
    if let Some(bridge) = state.render_bridge.as_mut() {
        bridge.admission_open = false;
        for carrier in RenderCarrier::all() {
            let index = carrier.index();
            if !bridge.hide_posted[index] {
                bridge.gens[index] += 1;
                let generation = bridge.gens[index];
                bridge.channels.hide(carrier, generation);
                bridge.hide_posted[index] = true;
            }
        }
        let _ = bridge.handle.as_mut().map(|handle| handle.request_stop());
    }
    // Product path graceful stop: close admission (owner stops pushing),
    // keep consumed pairs handled until the hook release, unhook on the
    // creator pump, and ack with a bounded wait. A missing ack returns an
    // unclean report without claiming clean and retains `Stopping` so no
    // overlapping worker can start; the existing recovery lifecycle is
    // untouched. Never waits indefinitely or holds owner locks while joining.
    // If this state is dropped after a timeout, the process-level reservation
    // still prevents a replacement pump while the old thread may be running.
    let mut input_stop_clean = true;
    if let Some(bridge) = state.input_bridge.as_mut() {
        let _ = bridge.handle.request_stop();
        // The loop has ended so no fresh snapshots enter after stop. The pump
        // closes admission and releases hooks without dispatching queued work.
        let report = bridge.handle.wait_stopped(crate::input_pump::STOP_WAIT);
        let mut event = serde_json::json!({"event":"input-stop","clean": report.clean, "unhook_ok": report.unhook_ok});
        if !report.clean {
            event["note"] = serde_json::json!(
                "input stop unclean; process exit releases hooks; no overlapping worker started"
            );
        }
        log_json_at(&log_path, event);
        input_stop_clean = report.clean;
    }
    // Renderer graceful stop: the loop has ended so no fresh frames enter
    // after stop (admission closed and epochs invalidated above), the
    // renderer destroys every carrier on its creator thread with verified
    // readbacks, and acks with a bounded wait. A missing ack returns an
    // unclean report without claiming clean and retains `Stopping` so no
    // overlapping worker can start; the existing recovery lifecycle is
    // untouched. Published overlay identities clear only after verified
    // destruction plus exit (never on timeout), so a recycled HWND value
    // can never linger as a stale exclusion while a live carrier may still
    // own it. Never waits indefinitely or holds owner locks while joining.
    let mut render_stop_clean = true;
    if let Some(bridge) = state.render_bridge.as_mut() {
        let _ = bridge.handle.as_mut().map(|handle| handle.request_stop());
        let report = bridge
            .handle
            .as_mut()
            .map(|handle| handle.wait_stopped(RENDER_STOP_WAIT))
            .unwrap_or(crate::render_handoff::RenderStopReport {
                destroyed_ok: false,
                clean: true,
            });
        let mut event = serde_json::json!({"event":"render-stop","clean": report.clean, "destroyed_ok": report.destroyed_ok});
        if !report.clean {
            event["note"] = serde_json::json!(
                "render stop unclean; process exit destroys carriers; no overlapping worker started"
            );
        }
        log_json_at(&log_path, event);
        render_stop_clean = report.clean;
        if report.clean {
            bridge.channels.clear_overlay_ids();
        }
        // Final per-query drain: presents acked before the stop wait may
        // hold unpolled diagnostics, and their acks are never polled again.
        // The queue preserves every completed query; the ack slot cannot.
        super::render_ack::drain_accent_queries(&mut state);
    }
    // Raw Input side-thread teardown: removes the registration, joins the
    // thread, and reports the final bounded outcome (a failed release
    // included). `Drop` on the state is the backstop for every other exit
    // path.
    state.cursor_wake.shutdown();
    if let Some(diag) = state.cursor_wake.take_diag() {
        log_json_at(
            &log_path,
            serde_json::json!({"event":"raw-pointer","op":diag.op,"ok":diag.ok}),
        );
    }
    // Owner tray teardown: graceful stop removes the icon (`NIM_DELETE`
    // through RAII `Drop`); a crash ghost is pruned by the next startup or
    // independent restore through the stable GUID. The explicit end line
    // marks graceful stop only.
    if let Some(tray) = tray {
        drop(tray);
        log_json_at(&log_path, serde_json::json!({"event":"tray-end"}));
    }
    // Owned overlay teardown: explicit destroy on graceful stop (process exit
    // destroys it implicitly after a crash, so no residue either way). With
    // a render bridge the renderer destroyed its carriers above and the
    // `*-end` lines report the last acknowledged applied state; otherwise
    // the same-thread carriers destroy inline as before.
    let border_snapshot = if state.render_bridge.is_some() {
        render_end_snapshot(&state, RenderCarrier::Border)
    } else {
        state.border_overlay.snapshot()
    };
    // Same-thread carriers never query: the single shared owner resolve
    // already logged its one record per version, and cache reads never
    // fabricate a query record. Bridged owners likewise never query here.
    state.border_overlay.destroy();
    log_json_at(
        &log_path,
        serde_json::json!({"event":"active-border-end","overlay": border_snapshot}),
    );
    let underlay_snapshot = if state.render_bridge.is_some() {
        render_end_snapshot(&state, RenderCarrier::Underlay)
    } else {
        state.underlay_overlay.snapshot()
    };
    state.underlay_overlay.destroy();
    log_json_at(
        &log_path,
        serde_json::json!({"event":"group-underlay-end","overlay": underlay_snapshot}),
    );
    // Drop-preview teardown: explicit nonactivating destroy on graceful
    // stop (process exit destroys it implicitly after a crash, so no
    // residue either way). No ledger, no registry, no hidden windows.
    let preview_snapshot = if state.render_bridge.is_some() {
        render_end_snapshot(&state, RenderCarrier::Preview)
    } else {
        state.preview_overlay.snapshot()
    };
    state.preview_overlay.destroy();
    log_json_at(
        &log_path,
        serde_json::json!({"event":"drag-preview-end","overlay": preview_snapshot}),
    );
    state.float_rects.clear();
    state.intent_snapshot.clear();
    log_json_at(
        &log_path,
        serde_json::json!({"event":"tile-end","ticks":state.tick}),
    );
    // Scope WinRT shutdown last: every resolve in this scope ran against the
    // one lazily initialized apartment, and all per-resolve `UISettings`
    // references are already dropped, so this balances exactly the one
    // `RoUninitialize` the scope owns (including S_FALSE; failed or absent
    // initialization owns nothing). The next scope in this process
    // initializes its own pair.
    state.accent_owner.shutdown();
    // Truthful stop accounting: a missing input-pump or renderer
    // acknowledgement never claims clean. Teardown above still ran (tray,
    // overlays, restore), so this only changes the reported outcome, never
    // the recovery lifecycle.
    if !input_stop_clean {
        return Err(err(
            "error: input pump stop unacknowledged; hooks released by process exit",
        ));
    }
    if !render_stop_clean {
        return Err(err(
            "error: render thread stop unacknowledged; carriers destroyed by process exit",
        ));
    }
    result
}

/// Seed `hidden_claims` from the exact startup ledger under the current
/// lease. The committed record after the startup initial commit carries
/// either zero claims or the exact adopted claims re-owned by this owner:
/// a read failure propagates and an owner mismatch refuses, so seeding
/// never proceeds from a foreign or unreadable record. The durable
/// `show.minimized` preimage is the original iconic state.
fn seed_hidden_claims(
    store: &LedgerStore,
    me: &ProcessIdentity,
) -> Result<std::collections::BTreeMap<crate::native_guards::WindowKey, HiddenRecord>> {
    let committed = store
        .committed()
        .map_err(|e| err(format!("error: startup ledger read: {e}")))?;
    seed_hidden_claims_from(committed, me)
}

fn seed_hidden_claims_from(
    committed: Option<crate::model::RecoveryLedger>,
    me: &ProcessIdentity,
) -> Result<std::collections::BTreeMap<crate::native_guards::WindowKey, HiddenRecord>> {
    let Some(ledger) = committed else {
        return Ok(std::collections::BTreeMap::new());
    };
    if ledger.owner != *me {
        return Err(err("refuse: ledger owner changed under lease"));
    }
    let mut seeded = std::collections::BTreeMap::new();
    for claim in ledger.windows {
        let key = crate::native_guards::WindowKey {
            hwnd: claim.hwnd,
            pid: claim.process.pid,
            creation: claim.process.process_creation.clone(),
        };
        seeded.insert(
            key,
            HiddenRecord {
                iconic: claim.show.minimized,
                claim,
            },
        );
    }
    Ok(seeded)
}

#[cfg(test)]
mod seed_tests {
    use super::*;

    fn me() -> ProcessIdentity {
        ProcessIdentity {
            pid: 999,
            process_creation: "owner-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\owner.exe".to_owned(),
        }
    }

    fn claim(hwnd: u64, minimized: bool) -> crate::model::WindowIdentity {
        crate::model::WindowIdentity {
            hwnd,
            process: ProcessIdentity {
                pid: 4242,
                process_creation: "proc-creation".to_owned(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Apps\\app.exe".to_owned(),
            },
            tag: "abcdef0123456789".to_owned(),
            kind: crate::model::WindowClaimKind::Product,
            show: crate::model::WindowShowState {
                minimized,
                maximized: false,
            },
            hide_uncertain: true,
        }
    }

    fn ledger(
        owner: ProcessIdentity,
        windows: Vec<crate::model::WindowIdentity>,
    ) -> crate::model::RecoveryLedger {
        crate::model::RecoveryLedger {
            v: crate::model::LEDGER_SCHEMA_VERSION,
            owner,
            windows,
            mouse_snap: None,
        }
    }

    #[test]
    fn seed_from_empty_and_adopted_records() {
        let owner = me();
        assert!(
            seed_hidden_claims_from(None, &owner)
                .expect("no ledger seeds empty")
                .is_empty(),
            "zero claims seed an empty table"
        );
        let seeded = seed_hidden_claims_from(
            Some(ledger(
                owner.clone(),
                vec![claim(7001, true), claim(7002, false)],
            )),
            &owner,
        )
        .expect("adopted claims seed");
        assert_eq!(seeded.len(), 2, "both adopted claims seed");
        let key = crate::native_guards::WindowKey {
            hwnd: 7001,
            pid: 4242,
            creation: "proc-creation".to_owned(),
        };
        let record = seeded.get(&key).expect("exact lifetime key");
        assert!(record.iconic, "iconic rides the show.minimized preimage");
        assert!(record.claim.hide_uncertain, "the durable mark rides along");
        assert!(
            !seeded
                .values()
                .find(|r| r.claim.hwnd == 7002)
                .expect("second claim")
                .iconic,
            "a normal preimage seeds non-iconic"
        );
    }

    #[test]
    fn seed_refuses_a_foreign_owner() {
        let mut foreign = me();
        foreign.process_creation = "other-creation".to_owned();
        let err = seed_hidden_claims_from(Some(ledger(foreign, vec![claim(7003, false)])), &me())
            .expect_err("foreign owner must refuse");
        assert!(
            err.to_string().contains("owner changed"),
            "refusal names the owner fence: {err}"
        );
    }

    #[test]
    fn seed_read_failure_fails_closed() {
        let dir = std::env::temp_dir().join(format!("omnitiler-seed-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let store = LedgerStore::open(&dir).expect("store open");
        std::fs::write(dir.join(crate::storage::LEDGER_FILE_NAME), "not a ledger")
            .expect("corrupt ledger");
        assert!(
            seed_hidden_claims(&store, &me()).is_err(),
            "an unreadable startup ledger refuses instead of seeding empty"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
