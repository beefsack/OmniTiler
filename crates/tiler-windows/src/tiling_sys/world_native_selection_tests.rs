#![forbid(unsafe_code)]
//! Selection-arrival desktop-exception regressions over the production
//! seam, plus the workspace-return leg that reaches the setter through
//! the explicit-selection exception.
//!
//! Split from the parent module at the file-size review; shared rig
//! helpers and the scripted natives come from the parent via `use super::*;`.

use super::*;

/// Workspace-return regression, occupied -> empty -> occupied: the
/// empty-workspace visit leaves the exact desktop holding the foreground,
/// and the return leg's remembered-target arrival focus effect must reach
/// the native setter through the explicit-selection desktop exception.
/// Failed before the fix: the readable-fullscreen desktop vetoed before the
/// primitive ran (user run-01dd65cae8797264 L97/103).
#[test]
fn selection_return_past_desktop_foreground_dispatches_setter() {
    use tiler_core::directional::OutputId as CoreOutputId;

    let mut env = env_with(120_001);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(120_001, 2401, "proc-401");
    admit_member(&mut env, &key, &ws, "w6", false);
    script_live(&key, "w6", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out.clone(), ws.clone());
    // Exact desktop holds the foreground after the empty-workspace visit:
    // readable captionless fullscreen shell owned by Explorer.
    let desktop = win_key(120_002, 2402, "proc-402");
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    fg_facts.shell_kind = crate::tiling::ShellKind::Desktop;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            desktop.hwnd,
            observed_for_with_exe(
                &desktop,
                "fg",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Windows\\explorer.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(desktop.hwnd, desktop.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(desktop.hwnd));
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            desktop.hwnd,
            ProcessIdentity {
                pid: desktop.pid,
                process_creation: desktop.creation.clone(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Windows\\explorer.exe".to_owned(),
            },
        )
    });
    S_SHELL.with(|m| *m.borrow_mut() = desktop.hwnd);
    S_SYSTEM_SHELL.with(|m| *m.borrow_mut() = Some("C:\\Windows\\explorer.exe".to_owned()));
    S_FG.with(|m| *m.borrow_mut() = desktop.hwnd);
    // Return-leg reply: remembered-target arrival focus effect on the
    // occupied workspace, exactly as the core mints it (`fx-<seq>`).
    let observed = vec![observed_for(
        &key,
        "w6",
        rect(0, 0, 800, 600),
        plain_facts(),
    )];
    let (mut diff, fresh) = convert(&env, &observed);
    // Accepted explicit selection: the command-derived desktop authority.
    diff.arm_selection_focus(true);
    let mut reply = reply_shell(7, 1, &[(out.as_str(), ws.as_str())]);
    reply.focus_request = Some(tiler_core::world_report::FocusRequest {
        id: "fx-7".to_owned(),
        target: tiler_core::world_report::FocusTarget::Window(WindowId("w6".to_owned())),
        issued_revision: 1,
        cause: tiler_core::world_report::FocusRequestCause::ExplicitCommand,
        output: CoreOutputId(out.clone()),
        workspace: ws.clone(),
        cmd_seq: Some(7),
        after_shown: Some(AfterShown {
            op: "op-return".to_owned(),
            obs: 1,
            members: vec![AfterShownMember {
                win: WindowId("w6".to_owned()),
                out: CoreOutputId(out.clone()),
                ws: ws.clone(),
                frame: Some(rect(0, 0, 800, 600)),
            }],
            views: vec![AfterShownScope {
                out: CoreOutputId(out.clone()),
                ws: ws.clone(),
            }],
            selected: vec![AfterShownScope {
                out: CoreOutputId(out.clone()),
                ws: ws.clone(),
            }],
            departing: Vec::new(),
        }),
    });
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert_eq!(row.id, "fx-7");
    assert_eq!(row.target, "w6");
    assert!(row.dispatched);
    assert!(
        row.primitive_called,
        "selection-return arrival must reach the setter past the desktop foreground"
    );
    assert!(
        row.desktop_exception,
        "the dispatch row must mark the desktop exception"
    );
}

/// The exception passes a fully proven desktop: the setter runs once with
/// no synthetic input, and the record marks the exception.
#[test]
fn selection_arrival_passes_proven_desktop_direct() {
    let mut env = env_with(120_010);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_010, 2410, "proc-410");
    let desktop = win_key(120_011, 2411, "proc-411");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    assert!(provenance);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(true));
    assert!(diag.primitive_called);
    assert_eq!(diag.native_return, Some(true));
    assert!(diag.desktop_exception);
}

/// A competing fullscreen game still vetoes with the grant armed: the
/// handle is not the live shell window.
#[test]
fn selection_arrival_still_vetoes_fullscreen_game() {
    let mut env = env_with(120_020);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_020, 2420, "proc-420");
    let game = win_key(120_021, 2421, "proc-421");
    script_arrival_target(&mut env, &target, "w6", &ws);
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            game.hwnd,
            observed_for_with_exe(
                &game,
                "fg",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Games\\game.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(game.hwnd, game.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(game.hwnd));
    S_FG.with(|m| *m.borrow_mut() = game.hwnd);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert!(!diag.desktop_exception);
}

/// An unknown fullscreen app with the shell handle equal to it still
/// vetoes: the executable is not the system shell.
#[test]
fn selection_arrival_still_vetoes_unknown_fullscreen_app() {
    let mut env = env_with(120_030);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_030, 2430, "proc-430");
    let foreign = win_key(120_031, 2431, "proc-431");
    script_arrival_target(&mut env, &target, "w6", &ws);
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            foreign.hwnd,
            observed_for_with_exe(
                &foreign,
                "fg",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Apps\\unknown.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(foreign.hwnd, foreign.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(foreign.hwnd));
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            foreign.hwnd,
            ProcessIdentity {
                pid: foreign.pid,
                process_creation: foreign.creation.clone(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Apps\\unknown.exe".to_owned(),
            },
        )
    });
    // Even with the shell handle naming this window, the executable proof
    // fails closed.
    S_SHELL.with(|m| *m.borrow_mut() = foreign.hwnd);
    S_SYSTEM_SHELL.with(|m| *m.borrow_mut() = Some("C:\\Windows\\explorer.exe".to_owned()));
    S_FG.with(|m| *m.borrow_mut() = foreign.hwnd);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert!(!diag.desktop_exception);
}

/// An unreadable shell-handle foreground vetoes: nothing proves the
/// desktop without a readable observation.
#[test]
fn selection_arrival_unreadable_shell_vetoes() {
    let mut env = env_with(120_040);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_040, 2440, "proc-440");
    script_arrival_target(&mut env, &target, "w6", &ws);
    // Shell handle names an unreadable window: no observation entry and
    // not visible, so the gate fails closed before any desktop proof.
    S_SHELL.with(|m| *m.borrow_mut() = 990_040);
    S_SYSTEM_SHELL.with(|m| *m.borrow_mut() = Some("C:\\Windows\\explorer.exe".to_owned()));
    S_FG.with(|m| *m.borrow_mut() = 990_040);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("unreadable"));
    assert!(!diag.desktop_exception);
}

/// A spoofed Progman-class window that is not the live shell handle
/// vetoes: class and basename alone are never authority.
#[test]
fn selection_arrival_spoof_progman_vetoes() {
    let mut env = env_with(120_050);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_050, 2450, "proc-450");
    let spoof = win_key(120_051, 2451, "proc-451");
    script_arrival_target(&mut env, &target, "w6", &ws);
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    fg_facts.shell_kind = crate::tiling::ShellKind::Desktop;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            spoof.hwnd,
            observed_for_with_exe(
                &spoof,
                "fg",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Windows\\explorer.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(spoof.hwnd, spoof.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(spoof.hwnd));
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            spoof.hwnd,
            ProcessIdentity {
                pid: spoof.pid,
                process_creation: spoof.creation.clone(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Windows\\explorer.exe".to_owned(),
            },
        )
    });
    // Live shell handle is a different window: the spoof's class, facts,
    // and basename prove nothing.
    S_SHELL.with(|m| *m.borrow_mut() = 991_051);
    S_SYSTEM_SHELL.with(|m| *m.borrow_mut() = Some("C:\\Windows\\explorer.exe".to_owned()));
    S_FG.with(|m| *m.borrow_mut() = spoof.hwnd);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert!(!diag.desktop_exception);
}

/// A fullscreen WorkerW surface (same Explorer process, desktop geometry)
/// that is not the exact shell handle vetoes.
#[test]
fn selection_arrival_workerw_surface_vetoes() {
    let mut env = env_with(120_060);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_060, 2460, "proc-460");
    let worker = win_key(120_061, 2461, "proc-461");
    script_arrival_target(&mut env, &target, "w6", &ws);
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    fg_facts.shell_kind = crate::tiling::ShellKind::Desktop;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            worker.hwnd,
            observed_for_with_exe(
                &worker,
                "fg",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Windows\\explorer.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(worker.hwnd, worker.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(worker.hwnd));
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            worker.hwnd,
            ProcessIdentity {
                pid: worker.pid,
                process_creation: worker.creation.clone(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Windows\\explorer.exe".to_owned(),
            },
        )
    });
    // Exact desktop is a different handle in the same process.
    S_SHELL.with(|m| *m.borrow_mut() = 991_061);
    S_PID.with(|m| m.borrow_mut().insert(991_061, worker.pid));
    S_SYSTEM_SHELL.with(|m| *m.borrow_mut() = Some("C:\\Windows\\explorer.exe".to_owned()));
    S_FG.with(|m| *m.borrow_mut() = worker.hwnd);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert!(!diag.desktop_exception);
}

/// A recycled shell handle (same HWND number, new process creation)
/// vetoes: HWND/PID/creation must agree across the gate's own reads.
#[test]
fn selection_arrival_recycled_shell_identity_vetoes() {
    let mut env = env_with(120_070);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_070, 2470, "proc-470");
    let desktop = win_key(120_071, 2471, "proc-471");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    // Same-process HWND reuse: the live process creation no longer matches
    // the observation read.
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            desktop.hwnd,
            ProcessIdentity {
                pid: desktop.pid,
                process_creation: "proc-471-recycled".to_owned(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Windows\\explorer.exe".to_owned(),
            },
        )
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert!(!diag.desktop_exception);
}

/// A non-system Explorer executable behind the shell handle vetoes: the
/// path must equal the trusted system directory derivation.
#[test]
fn selection_arrival_wrong_shell_executable_vetoes() {
    let mut env = env_with(120_080);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_080, 2480, "proc-480");
    let desktop = win_key(120_081, 2481, "proc-481");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    // Consistent reads, but the executable is not the system shell.
    S_OBSERVE.with(|m| {
        if let Some(entry) = m.borrow_mut().get_mut(&desktop.hwnd) {
            entry.identity.exe_path = "C:\\Evil\\explorer.exe".to_owned();
        }
    });
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            desktop.hwnd,
            ProcessIdentity {
                pid: desktop.pid,
                process_creation: desktop.creation.clone(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Evil\\explorer.exe".to_owned(),
            },
        )
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert!(!diag.desktop_exception);
}

/// A shell process under a different user/session vetoes.
#[test]
fn selection_arrival_shell_user_session_mismatch_vetoes() {
    let mut env = env_with(120_090);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_090, 2490, "proc-490");
    let desktop = win_key(120_091, 2491, "proc-491");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    // Consistent reads under a foreign session.
    S_OBSERVE.with(|m| {
        if let Some(entry) = m.borrow_mut().get_mut(&desktop.hwnd) {
            entry.identity.user_sid = "S-1-5-21-9999".to_owned();
            entry.identity.session_id = 9;
        }
    });
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            desktop.hwnd,
            ProcessIdentity {
                pid: desktop.pid,
                process_creation: desktop.creation.clone(),
                user_sid: "S-1-5-21-9999".to_owned(),
                session_id: 9,
                exe_path: "C:\\Windows\\explorer.exe".to_owned(),
            },
        )
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert!(!diag.desktop_exception);
}

/// An unavailable shell handle (`GetShellWindow` zero) vetoes: a null
/// foreground proves nothing.
#[test]
fn selection_arrival_missing_shell_handle_vetoes() {
    let mut env = env_with(120_100);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_100, 2500, "proc-500");
    let desktop = win_key(120_101, 2501, "proc-501");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    S_SHELL.with(|m| *m.borrow_mut() = 0);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert!(!diag.desktop_exception);
}

/// A foreground race to a game between the gate proof and the setter
/// refuses: the pre-actuation recheck requires a fresh equal proof, and
/// the setter never runs.
#[test]
fn selection_arrival_foreground_race_to_game_refuses_at_recheck() {
    let mut env = env_with(120_110);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_110, 2510, "proc-510");
    let desktop = win_key(120_111, 2511, "proc-511");
    let game = win_key(120_112, 2512, "proc-512");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    let mut game_facts = plain_facts();
    game_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            game.hwnd,
            observed_for_with_exe(
                &game,
                "fg",
                rect(0, 0, 1920, 1080),
                game_facts,
                "C:\\Games\\game.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(game.hwnd, game.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(game.hwnd));
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    // Exact staging: the gate's own proof reads (fast path, final bracket,
    // entry probe, recheck probe) still name the desktop; only the final
    // re-proof sample names the game. An earlier race fails the gate proof
    // (no exception marker), a later one would run the setter.
    S_FG.with(|m| *m.borrow_mut() = game.hwnd);
    S_FG_SEQ.with(|m| m.borrow_mut().extend([desktop.hwnd; 5]));
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    // The recheck refusal names its reason distinctly from a gate-time
    // veto.
    assert_eq!(diag.refusal_reason, Some("arrival-recheck"));
    // The gate did pass through the exception before the race, so the row
    // marks it even though the setter never ran.
    assert!(diag.desktop_exception);
}

/// Shared assertions for an exception-path pre-actuation desktop/modal
/// refusal: no setter, named gate plus reason, and the gate-pass marker
/// (never an actuation claim).
fn assert_recheck_refusal(diag: &FocusCallDiag, gate: &'static str, reason: Option<&'static str>) {
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some(gate));
    assert_eq!(diag.refusal_reason, reason);
    assert!(diag.desktop_exception);
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
}

/// Shared assertions for an exception-path pre-actuation ambiguous hold
/// (hook or target drift): no setter, no refusal gate (at-most-once, like
/// entry), but the gate-pass marker still rides.
fn assert_recheck_ambiguous(outcome: &Result<bool, ()>, diag: &FocusCallDiag) {
    assert_eq!(outcome, &Err(()));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, None);
    assert!(diag.desktop_exception);
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
}

/// A mismatched observed HWND never proves: the gate observation must name
/// the gate foreground itself.
#[test]
fn selection_arrival_mismatched_observed_hwnd_vetoes() {
    let mut env = env_with(120_160);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_160, 2560, "proc-560");
    let desktop = win_key(120_161, 2561, "proc-561");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    // Identity reads agree, but the observation names another window.
    S_OBSERVE.with(|m| {
        if let Some(entry) = m.borrow_mut().get_mut(&desktop.hwnd) {
            entry.hwnd = desktop.hwnd + 50;
        }
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert!(!diag.desktop_exception);
}

/// A shell handle that changes during the recheck refuses: the gate proof
/// passed, the final bracket does not.
#[test]
fn selection_arrival_shell_drift_during_recheck_refuses() {
    let mut env = env_with(120_161);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_162, 2562, "proc-562");
    let desktop = win_key(120_163, 2563, "proc-563");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    // Gate fast-path plus bracket agree; the recheck reads unavailable.
    // (The gate proof itself samples the shell handle twice.)
    S_SHELL_SEQ.with(|m| m.borrow_mut().extend([desktop.hwnd, desktop.hwnd, 0]));
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert_recheck_refusal(&diag, "focus-write-veto", Some("arrival-recheck"));
}

/// A shell PID that changes during the recheck proof refuses.
#[test]
fn selection_arrival_pid_drift_during_recheck_refuses() {
    let mut env = env_with(120_164);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_165, 2565, "proc-565");
    let desktop = win_key(120_166, 2566, "proc-566");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    // Two gate reads agree, then the recheck proof reads a recycled PID.
    S_PID_SEQ.with(|m| {
        m.borrow_mut().extend([
            (desktop.hwnd, desktop.pid),
            (desktop.hwnd, desktop.pid),
            (desktop.hwnd, 9999),
        ])
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert_recheck_refusal(&diag, "focus-write-veto", Some("arrival-recheck"));
}

/// A shell PID that changes inside the recheck's final bracket refuses:
/// the recheck proof passed, the closing HWND-to-PID read does not.
#[test]
fn selection_arrival_pid_drift_in_final_bracket_refuses() {
    let mut env = env_with(120_167);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_168, 2568, "proc-568");
    let desktop = win_key(120_169, 2569, "proc-569");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    // Gate pair plus recheck proof agree; only the bracket read drifts.
    S_PID_SEQ.with(|m| {
        m.borrow_mut().extend([
            (desktop.hwnd, desktop.pid),
            (desktop.hwnd, desktop.pid),
            (desktop.hwnd, desktop.pid),
            (desktop.hwnd, 9999),
        ])
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert_recheck_refusal(&diag, "focus-write-veto", Some("arrival-recheck"));
}

/// A shell process creation that changes during the recheck refuses.
#[test]
fn selection_arrival_creation_drift_during_recheck_refuses() {
    let mut env = env_with(120_170);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_171, 2571, "proc-571");
    let desktop = win_key(120_172, 2572, "proc-572");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    let desktop_ident = || ProcessIdentity {
        pid: desktop.pid,
        process_creation: desktop.creation.clone(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Windows\\explorer.exe".to_owned(),
    };
    // Gate identity pops healthy; only the recheck pops the recycled
    // creation.
    S_IDENT_SEQ.with(|m| {
        m.borrow_mut().extend([
            (desktop.hwnd, Some(desktop_ident())),
            (
                desktop.hwnd,
                Some(ProcessIdentity {
                    process_creation: "proc-572-recycled".to_owned(),
                    ..desktop_ident()
                }),
            ),
        ])
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert_recheck_refusal(&diag, "focus-write-veto", Some("arrival-recheck"));
}

/// A shell executable that changes during the recheck refuses.
#[test]
fn selection_arrival_exe_drift_during_recheck_refuses() {
    let mut env = env_with(120_173);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_174, 2574, "proc-574");
    let desktop = win_key(120_175, 2575, "proc-575");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    let desktop_ident = || ProcessIdentity {
        pid: desktop.pid,
        process_creation: desktop.creation.clone(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Windows\\explorer.exe".to_owned(),
    };
    S_IDENT_SEQ.with(|m| {
        m.borrow_mut().extend([
            (desktop.hwnd, Some(desktop_ident())),
            (
                desktop.hwnd,
                Some(ProcessIdentity {
                    exe_path: "C:\\Evil\\explorer.exe".to_owned(),
                    ..desktop_ident()
                }),
            ),
        ])
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert_recheck_refusal(&diag, "focus-write-veto", Some("arrival-recheck"));
}

/// A shell user/session that changes during the recheck refuses.
#[test]
fn selection_arrival_session_drift_during_recheck_refuses() {
    let mut env = env_with(120_176);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_177, 2577, "proc-577");
    let desktop = win_key(120_178, 2578, "proc-578");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    let desktop_ident = || ProcessIdentity {
        pid: desktop.pid,
        process_creation: desktop.creation.clone(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Windows\\explorer.exe".to_owned(),
    };
    S_IDENT_SEQ.with(|m| {
        m.borrow_mut().extend([
            (desktop.hwnd, Some(desktop_ident())),
            (
                desktop.hwnd,
                Some(ProcessIdentity {
                    user_sid: "S-1-5-21-9999".to_owned(),
                    session_id: 9,
                    ..desktop_ident()
                }),
            ),
        ])
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert_recheck_refusal(&diag, "focus-write-veto", Some("arrival-recheck"));
}

/// An unreadable shell identity during the recheck refuses: the gate
/// proof passed, the fresh proof cannot read.
#[test]
fn selection_arrival_unreadable_recheck_refuses() {
    let mut env = env_with(120_179);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_180, 2580, "proc-580");
    let desktop = win_key(120_181, 2581, "proc-581");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    let desktop_ident = || ProcessIdentity {
        pid: desktop.pid,
        process_creation: desktop.creation.clone(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Windows\\explorer.exe".to_owned(),
    };
    S_IDENT_SEQ.with(|m| {
        m.borrow_mut()
            .extend([(desktop.hwnd, Some(desktop_ident())), (desktop.hwnd, None)])
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert_recheck_refusal(&diag, "focus-write-veto", Some("arrival-recheck"));
}

/// A hook arriving between the gate and the recheck holds ambiguous:
/// at-most-once, like entry.
#[test]
fn selection_arrival_hook_at_recheck_holds_ambiguous() {
    let mut env = env_with(120_182);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_183, 2583, "proc-583");
    let desktop = win_key(120_184, 2584, "proc-584");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    // Entry read clear, recheck read pending.
    S_HOOK_SEQ.with(|m| m.borrow_mut().extend([false, true]));
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_recheck_ambiguous(&outcome, &diag);
}

/// A modal loop starting between the gate and the recheck refuses under
/// the existing move-size vocabulary.
#[test]
fn selection_arrival_modal_at_recheck_refuses() {
    let mut env = env_with(120_185);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_186, 2586, "proc-586");
    let desktop = win_key(120_187, 2587, "proc-587");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    // Entry probe clear, recheck probe active.
    S_MOVE_SIZE_SEQ.with(|m| {
        m.borrow_mut()
            .extend([(target.hwnd, Some(false)), (target.hwnd, Some(true))])
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert_recheck_refusal(&diag, "move-size-veto", None);
}

/// A target that departs between the gate and the recheck holds
/// ambiguous: at-most-once, like entry.
#[test]
fn selection_arrival_target_departure_at_recheck_holds_ambiguous() {
    let mut env = env_with(120_188);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_189, 2589, "proc-589");
    let desktop = win_key(120_190, 2590, "proc-590");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    // Gate observation succeeds; the fresh recheck observation fails.
    S_OBSERVE_FAIL_SEQ.with(|m| {
        m.borrow_mut()
            .extend([(target.hwnd, false), (target.hwnd, true)])
    });
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_recheck_ambiguous(&outcome, &diag);
}

/// A fullscreen file-Explorer window that is not the exact shell handle
/// vetoes: same executable, wrong window.
#[test]
fn selection_arrival_fullscreen_explorer_window_vetoes() {
    let mut env = env_with(120_191);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_192, 2592, "proc-592");
    let browser = win_key(120_193, 2593, "proc-593");
    script_arrival_target(&mut env, &target, "w6", &ws);
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            browser.hwnd,
            observed_for_with_exe(
                &browser,
                "fg",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Windows\\explorer.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(browser.hwnd, browser.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(browser.hwnd));
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            browser.hwnd,
            ProcessIdentity {
                pid: browser.pid,
                process_creation: browser.creation.clone(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Windows\\explorer.exe".to_owned(),
            },
        )
    });
    // Exact desktop is a different handle: no exemption for fellow
    // Explorer windows.
    S_SHELL.with(|m| *m.borrow_mut() = 991_193);
    S_SYSTEM_SHELL.with(|m| *m.borrow_mut() = Some("C:\\Windows\\explorer.exe".to_owned()));
    S_FG.with(|m| *m.borrow_mut() = browser.hwnd);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert!(!diag.desktop_exception);
}

/// A fullscreen shell popup (Start surface) that is not the exact shell
/// handle vetoes: shell process family, wrong window and executable.
#[test]
fn selection_arrival_fullscreen_shell_popup_vetoes() {
    let mut env = env_with(120_194);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_195, 2595, "proc-595");
    let popup = win_key(120_196, 2596, "proc-596");
    script_arrival_target(&mut env, &target, "w6", &ws);
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            popup.hwnd,
            observed_for_with_exe(
                &popup,
                "fg",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Windows\\SystemApps\\StartMenuExperienceHost.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(popup.hwnd, popup.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(popup.hwnd));
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            popup.hwnd,
            ProcessIdentity {
                pid: popup.pid,
                process_creation: popup.creation.clone(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Windows\\SystemApps\\StartMenuExperienceHost.exe".to_owned(),
            },
        )
    });
    S_SHELL.with(|m| *m.borrow_mut() = 991_196);
    S_SYSTEM_SHELL.with(|m| *m.borrow_mut() = Some("C:\\Windows\\explorer.exe".to_owned()));
    S_FG.with(|m| *m.borrow_mut() = popup.hwnd);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert!(!diag.desktop_exception);
}

/// Without selection provenance the same desktop foreground vetoes:
/// directional focus, send/migrate follow, and observation effects never
/// ride the exception.
#[test]
fn unproven_arrival_still_vetoes_desktop() {
    let mut env = env_with(120_130);
    let ws = "ws1".to_owned();
    let target = win_key(120_130, 2530, "proc-530");
    let desktop = win_key(120_131, 2531, "proc-531");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    // Unproven lane (no frozen after-shown provenance): existing behavior
    // exactly.
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w6");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert!(!diag.desktop_exception);
}

/// A non-fullscreen taskbar foreground needs no exception: the ordinary
/// gate passes without marking it.
#[test]
fn selection_arrival_taskbar_foreground_needs_no_exception() {
    let mut env = env_with(120_140);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_140, 2540, "proc-540");
    let taskbar = win_key(120_141, 2541, "proc-541");
    script_arrival_target(&mut env, &target, "w6", &ws);
    let fg_facts = plain_facts();
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            taskbar.hwnd,
            observed_for_with_exe(
                &taskbar,
                "fg",
                rect(0, 1040, 1920, 40),
                fg_facts,
                "C:\\Windows\\explorer.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(taskbar.hwnd, taskbar.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(taskbar.hwnd));
    S_SHELL.with(|m| *m.borrow_mut() = 991_141);
    S_SYSTEM_SHELL.with(|m| *m.borrow_mut() = Some("C:\\Windows\\explorer.exe".to_owned()));
    S_FG.with(|m| *m.borrow_mut() = taskbar.hwnd);
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let provenance = select_provenance(&reply);
    let (outcome, diag) = arrival_call(&mut env, provenance, "w6");
    assert_eq!(outcome, Ok(true));
    assert!(diag.primitive_called);
    assert!(!diag.desktop_exception);
}

/// Observation-only replies dispatch no focus: with the desktop holding
/// the foreground and no effects, the pass emits no dispatch row.
#[test]
fn observation_only_desktop_focus_loss_dispatches_nothing() {
    let mut env = env_with(120_150);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(120_150, 2550, "proc-550");
    let desktop = win_key(120_151, 2551, "proc-551");
    script_arrival_target(&mut env, &target, "w6", &ws);
    script_healthy_desktop(&desktop);
    let observed = vec![observed_for(
        &target,
        "w6",
        rect(0, 0, 800, 600),
        plain_facts(),
    )];
    let (mut diff, fresh) = convert(&env, &observed);
    // Observation reply: no effects, no grant (observation ticks never
    // arm one).
    let reply = reply_shell(7, 1, &[(out.as_str(), ws.as_str())]);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert!(stats.focus_dispatch.is_empty());
}

/// Desktop-exception authority is the five explicit workspace-selection
/// commands only, and only for that command's exact explicit focus effect
/// with a frozen after-shown scope. A selection-backed follow-send carries
/// `after_shown` too but must never arm the exception.
#[test]
fn selection_focus_authority_is_explicit_selection_only() {
    use super::super::super::world_sequencer::WorldSequencer;
    use tiler_core::directional::WindowId as CoreWindowId;

    let out = "out-1".to_owned();
    let ws = "ws-1".to_owned();
    let reply = fx_reply(&out, &ws, "fx-7", "w6");
    let selects = [
        WorldCommand::SelectWorkspace {
            output: OutputId(out.clone()),
            workspace: tiler_core::directional::WorkspaceId(ws.clone()),
        },
        WorldCommand::SelectNumbered {
            output: Some(OutputId(out.clone())),
            index: 2,
        },
        WorldCommand::SelectRelative {
            output: None,
            delta: 1,
        },
        WorldCommand::SelectPrevious { output: None },
        WorldCommand::SelectTrailing { output: None },
    ];
    for command in &selects {
        assert!(
            WorldSequencer::selection_focus_authority_for(Some(command), Some(7), &reply),
            "explicit selection arms its exact explicit focus: {command:?}"
        );
    }
    let follow_send = WorldCommand::SendNumbered {
        window: tiler_core::directional::WindowSubject::Window(CoreWindowId("w6".to_owned())),
        source: tiler_core::world_report::SendSource::Explicit(OutputId(out.clone())),
        index: 0,
        follow: true,
    };
    let non_selects = [
        WorldCommand::Focus {
            window: tiler_core::directional::WindowSubject::Window(CoreWindowId("w6".to_owned())),
        },
        WorldCommand::MigrateWorkspace {
            source_output: OutputId(out.clone()),
            target_output: OutputId("out-2".to_owned()),
            workspace: tiler_core::directional::WorkspaceId(ws.clone()),
        },
        WorldCommand::SetWorkspaceTiling {
            output: OutputId(out.clone()),
            workspace: tiler_core::directional::WorkspaceId(ws.clone()),
            tiled: false,
        },
        follow_send,
    ];
    for command in &non_selects {
        assert!(
            !WorldSequencer::selection_focus_authority_for(Some(command), Some(7), &reply),
            "non-selection command never arms the desktop exception: {command:?}"
        );
    }
    // The reply must be this command's own explicit outcome: no command,
    // no sequence, wrong cause, or no frozen scope never arms.
    assert!(!WorldSequencer::selection_focus_authority_for(
        None,
        Some(7),
        &reply
    ));
    assert!(!WorldSequencer::selection_focus_authority_for(
        Some(&selects[0]),
        None,
        &reply
    ));
    assert!(!WorldSequencer::selection_focus_authority_for(
        Some(&selects[0]),
        Some(8),
        &reply
    ));
    let mut automatic = reply.clone();
    automatic.focus_request.as_mut().expect("focus").cause =
        tiler_core::world_report::FocusRequestCause::AutomaticAdmission;
    assert!(!WorldSequencer::selection_focus_authority_for(
        Some(&selects[0]),
        Some(7),
        &automatic
    ));
    let mut unscoped = reply.clone();
    unscoped.focus_request.as_mut().expect("focus").after_shown = None;
    assert!(!WorldSequencer::selection_focus_authority_for(
        Some(&selects[0]),
        Some(7),
        &unscoped
    ));
    // A selection reply with no retained request has nothing to bind.
    let bare = reply_shell(7, 1, &[(out.as_str(), ws.as_str())]);
    assert!(!WorldSequencer::selection_focus_authority_for(
        Some(&selects[0]),
        Some(7),
        &bare
    ));
    // Focus-follows-cursor is never the command's explicit outcome.
    let mut cursor_follow = reply.clone();
    cursor_follow.focus_request.as_mut().expect("focus").cause =
        tiler_core::world_report::FocusRequestCause::FocusFollowsCursor;
    assert!(!WorldSequencer::selection_focus_authority_for(
        Some(&selects[0]),
        Some(7),
        &cursor_follow
    ));
    // The frozen scope must actually contain the request's exact target at
    // its exact output and workspace. A tampered target, output, or
    // workspace, or an empty member scope, never rides the exception even
    // with a valid accepted selection triple.
    let mut tampered_target = reply.clone();
    tampered_target
        .focus_request
        .as_mut()
        .expect("focus")
        .target = tiler_core::world_report::FocusTarget::Window(WindowId("w9".to_owned()));
    assert!(
        !WorldSequencer::selection_focus_authority_for(
            Some(&selects[0]),
            Some(7),
            &tampered_target
        ),
        "a focus target absent from the frozen members never arms"
    );
    let mut tampered_output = reply.clone();
    tampered_output
        .focus_request
        .as_mut()
        .expect("focus")
        .output = OutputId("out-2".to_owned());
    assert!(
        !WorldSequencer::selection_focus_authority_for(
            Some(&selects[0]),
            Some(7),
            &tampered_output
        ),
        "a mismatched frozen output never arms"
    );
    let mut tampered_workspace = reply.clone();
    tampered_workspace
        .focus_request
        .as_mut()
        .expect("focus")
        .workspace = "ws-2".to_owned();
    assert!(
        !WorldSequencer::selection_focus_authority_for(
            Some(&selects[0]),
            Some(7),
            &tampered_workspace
        ),
        "a mismatched frozen workspace never arms"
    );
    let mut memberless = reply.clone();
    memberless
        .focus_request
        .as_mut()
        .expect("focus")
        .after_shown
        .as_mut()
        .expect("scope")
        .members
        .clear();
    assert!(
        !WorldSequencer::selection_focus_authority_for(Some(&selects[0]), Some(7), &memberless),
        "an empty frozen member scope never arms"
    );
}

#[test]
fn live_intent_rejects_a_recycled_pid_creation_or_tag() {
    let mut env = env_with(110_499);
    let key = win_key(110_499, 2149, "proc-69");
    admit_member(&mut env, &key, "ws1", "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());

    let mut native = assemble(&mut env, scripted());
    native
        .write_intent_storage(
            "w1",
            Some(tiler_core::intent_data::IntentData::new(Some(true), None)),
        )
        .expect("store float intent for the admitted member");
    assert_eq!(native.read_intent_storage("w1").unwrap().float, Some(true));
    assert!(native.read_window("w1").unwrap().floating);

    S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-2".to_owned()));
    assert_eq!(native.read_intent_storage("w1"), None);
    assert!(!native.read_window("w1").unwrap().floating);
    S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
    for stale in [
        win_key(key.hwnd, key.pid, "new-process"),
        win_key(key.hwnd, key.pid + 1, &key.creation),
    ] {
        S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(&stale)));
        assert_eq!(native.read_intent_storage("w1"), None);
    }
}

/// Hidden fallback facts: a committed-hidden member's failed visible read
/// still rides the observed-hidden seam, so the resulting hide receipt
/// carries the live host-hidden/cape facts instead of a synthesized
/// unknown. The visible observer rejects hidden windows (exactly like
/// production), so only the observed-hidden read can supply them.
#[test]
fn hidden_fallback_publishes_observed_facts() {
    let mut env = env_with(110_500);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_500, 2150, "proc-70");
    admit_member(&mut env, &key, &ws, "w1", false);
    env.state
        .member_rects
        .insert("w1".to_owned(), rect(0, 0, 800, 600));
    env.state.hidden_claims.insert(
        key.clone(),
        super::super::super::HiddenRecord {
            claim: valid_claim(key.hwnd, &identity_of(&key)),
            iconic: false,
        },
    );
    let mut facts = plain_facts();
    facts.visible = false;
    script_live(&key, "w1", rect(0, 0, 800, 600), facts);
    S_VISIBLE.with(|m| {
        m.borrow_mut().remove(&key.hwnd);
    });
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&key.hwnd)),
        "the visible observer must fail for a hidden claim"
    );
    let (mut diff, fresh) = convert(&env, &[]);
    let mut reply = reply_shell(7, 1, &[(out.as_str(), ws.as_str())]);
    reply.windows.push(WindowDesire {
        lifetime: WindowId("w1".to_owned()),
        output: OutputId(out.clone()),
        workspace: ws.clone(),
        allocation: None,
        effective_frame: None,
        frame_authority: Auth::Untouched,
        membership_authority: Auth::Untouched,
        floating: false,
        float_origin: None,
        frame_operation: None,
        command_seq: None,
        visibility: Some(tiler_core::world_report::VisibilityTarget {
            shown: false,
            revision: 1,
            fallback: false,
        }),
        visibility_authority: Auth::Controlled,
        state: Vec::new(),
    });
    let mut native = assemble(&mut env, scripted());
    let _ = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    let attempts = diff.take_visibility_attempts();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    let post = attempts[0].post.expect("hide receipt sample");
    assert_eq!(post.visibility.visible, Some(false));
    assert_eq!(post.visibility.suppression_owned, Some(true));
    assert_eq!(
        post.host_hidden,
        Some(false),
        "observed-hidden facts must ride the fallback read"
    );
    assert_eq!(post.minimized, Some(false));

    native
        .write_intent_storage(
            "w1",
            Some(tiler_core::intent_data::IntentData::new(Some(true), None)),
        )
        .expect("persist hidden float intent");
    let hidden = native.read_window("w1").expect("committed hidden lifetime");
    assert!(hidden.hidden && hidden.floating && !hidden.sticky);
}
