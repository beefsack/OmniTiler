#![forbid(unsafe_code)]
//! Hide-seed snapshots, write-state scope fences, and focus
//! refusal/veto diagnostics over the production seam.
//!
//! Split from the parent module at the file-size review; shared rig
//! helpers and the scripted natives come from the parent via `use super::*;`.

use super::*;

#[test]
fn hide_seeds_hidden_snapshot_with_fresh_proven_frame() {
    // Stress-home-away regression: a tiled write lands accepted with an
    // exact readback, then the member hides in the same pass. The staged
    // hidden snapshot must carry the freshly proven frame, not the pre-write
    // slot: the core prefers the staged fact over the readback
    // (`world_frames::attempt_observed`), so a stale snapshot pins the
    // permanent clamp lane while the fresh one clears it
    // (observed == target).
    let mut rig = hide_seed_rig(120_101);
    let mut native = assemble_with_views(
        &mut rig.env,
        scripted(),
        Some((rig.out.clone(), rig.ws2.clone())),
    );
    assert!(native.switch_view(&rig.out, &rig.ws2).expect("switch"));
    assert!(
        native.hidden_claims.contains_key(&rig.leaving),
        "leaving member hides in place"
    );
    let seeds = native.take_hidden_seeds();
    assert_eq!(seeds, vec![(rig.leaving.clone(), rig.proven)]);
    drop(native);
    // Post-hide the window reads invisible: no live row rides.
    S_VISIBLE.with(|m| m.borrow_mut().remove(&rig.leaving.hwnd));
    let areas = seed_test_areas();
    // Before the drain the report still stages the pre-write slot: the exact
    // stale-fact shape that pins the core clamp lane against the proven
    // exact readback.
    assert_eq!(hidden_fact_rect(&rig.env, &areas), rig.old);
    // Production drain, then the report stages the proven frame, which
    // clears the attempt instead of clamping it.
    drain_seeds(&mut rig.env.state, seeds);
    assert_eq!(rig.env.state.member_rects.get("w1"), Some(&rig.proven));
    assert_eq!(hidden_fact_rect(&rig.env, &areas), rig.proven);
}

#[test]
fn hide_seeds_float_snapshot_for_floated_member() {
    // Float lane routes to `float_rects` and leaves the tile slot alone.
    let mut rig = hide_seed_rig(120_102);
    rig.env.state.seed_float(rig.leaving.clone());
    let old_float = rect(10, 10, 200, 200);
    rig.env.state.float_rects.insert("w1".to_owned(), old_float);
    let mut native = assemble_with_views(
        &mut rig.env,
        scripted(),
        Some((rig.out.clone(), rig.ws2.clone())),
    );
    assert!(native.switch_view(&rig.out, &rig.ws2).expect("switch"));
    let seeds = native.take_hidden_seeds();
    assert_eq!(seeds, vec![(rig.leaving.clone(), rig.proven)]);
    drop(native);
    S_VISIBLE.with(|m| m.borrow_mut().remove(&rig.leaving.hwnd));
    let areas = seed_test_areas();
    assert_eq!(hidden_fact_rect(&rig.env, &areas), old_float);
    drain_seeds(&mut rig.env.state, seeds);
    assert_eq!(rig.env.state.float_rects.get("w1"), Some(&rig.proven));
    assert_eq!(
        rig.env.state.member_rects.get("w1"),
        Some(&rig.old),
        "tile slot untouched for the float lane"
    );
    assert_eq!(hidden_fact_rect(&rig.env, &areas), rig.proven);
}

#[test]
fn hide_without_live_frame_keeps_stale_fallback_without_seed() {
    // No live proof at hide time (identity and lifetime still verify, but
    // the frame no longer reads): the hide commits, no seed is recorded, and
    // the report keeps the existing fallback instead of fabricating geometry
    // from the desired target.
    let mut rig = hide_seed_rig(120_103);
    S_VISIBLE.with(|m| m.borrow_mut().remove(&rig.leaving.hwnd));
    S_OBSERVE.with(|m| m.borrow_mut().remove(&rig.leaving.hwnd));
    let mut native = assemble_with_views(
        &mut rig.env,
        scripted(),
        Some((rig.out.clone(), rig.ws2.clone())),
    );
    assert!(native.switch_view(&rig.out, &rig.ws2).expect("switch"));
    assert!(
        native.hidden_claims.contains_key(&rig.leaving),
        "hide still commits without a live frame"
    );
    assert!(
        native.take_hidden_seeds().is_empty(),
        "no live proof, no seed"
    );
    drop(native);
    let areas = seed_test_areas();
    assert_eq!(
        hidden_fact_rect(&rig.env, &areas),
        rig.old,
        "existing fallback retained"
    );
}

#[test]
fn genuine_reveal_records_one_production_row_and_noop_records_none() {
    // A committed hide claim that is revealed is a real hide→show
    // transition: one `workspace-reveal` record per actuation, with the
    // refused attempt visible and the successful retry named `revealed`.
    // A reveal call with no claim (the first switch to the already-shown
    // view) records nothing, so absence of a row stays honest.
    let mut rig = hide_seed_rig(120_105);
    let ws1 = "ws1".to_owned();
    let mut native = assemble_with_views(
        &mut rig.env,
        scripted(),
        Some((rig.out.clone(), rig.ws2.clone())),
    );
    native.switch_view(&rig.out, &rig.ws2).expect("hide");
    assert!(
        native.hidden_claims.contains_key(&rig.leaving),
        "leaving member hides"
    );
    assert!(
        native.take_reveals().is_empty(),
        "a hide is never a reveal row"
    );
    // Definite reveal refusal: the product post rejected, so the
    // switch settles not-arrived (never ambiguous) and the attempt
    // records refused - the serial vocabulary restored.
    S_REVEAL.with(|m| {
        m.borrow_mut()
            .insert(rig.leaving.hwnd, Err("refused: scripted".to_owned()))
    });
    assert_eq!(
        native.switch_view(&rig.out, &ws1),
        Ok(false),
        "refused reveal reports no arrival without ambiguity"
    );
    assert!(native.hidden_claims.contains_key(&rig.leaving));
    let refused = native.take_reveals();
    assert_eq!(refused.len(), 1, "one row per attempted reveal");
    assert_eq!(refused[0].token.as_deref(), Some("w1"));
    assert_eq!(refused[0].outcome, "refused");
    assert_eq!(refused[0].detail, Some("reveal-refused"));
    // Proven retry: exactly one more row, named revealed, claim retired.
    S_REVEAL.with(|m| m.borrow_mut().insert(rig.leaving.hwnd, Ok(Revealed::Shown)));
    native.switch_view(&rig.out, &ws1).expect("reveal");
    assert!(!native.hidden_claims.contains_key(&rig.leaving));
    let revealed = native.take_reveals();
    assert_eq!(revealed.len(), 1);
    assert_eq!(revealed[0].token.as_deref(), Some("w1"));
    assert_eq!(revealed[0].outcome, "revealed");
    assert_eq!(revealed[0].detail, None);
    // No claim left: the same view call posts nothing and records nothing.
    native.switch_view(&rig.out, &ws1).expect("no-op view");
    assert!(native.take_reveals().is_empty());
}

#[test]
fn absent_reveal_is_recorded_as_retired() {
    let mut rig = hide_seed_rig(120_106);
    let mut native = assemble_with_views(
        &mut rig.env,
        scripted(),
        Some((rig.out.clone(), rig.ws2.clone())),
    );
    native.switch_view(&rig.out, &rig.ws2).expect("hide");
    assert!(native.hidden_claims.contains_key(&rig.leaving));
    S_REVEAL.with(|m| {
        m.borrow_mut()
            .insert(rig.leaving.hwnd, Ok(Revealed::Retired))
    });

    assert_eq!(
        native.reveal_windows_batch(&["w1"])[0],
        Ok(false),
        "retire absent member"
    );
    assert!(!native.hidden_claims.contains_key(&rig.leaving));
    let rows = native.take_reveals();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].outcome, "retired");
    assert_eq!(rows[0].detail, Some("absent"));
}

#[test]
fn hide_identity_drift_refuses_without_seed() {
    // Recycled HWND: the live process no longer names the member lifetime.
    // The hide refuses and records nothing.
    let mut rig = hide_seed_rig(120_104);
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            rig.leaving.hwnd,
            ProcessIdentity {
                pid: 9999,
                ..identity_of(&rig.leaving)
            },
        )
    });
    let mut native = assemble_with_views(
        &mut rig.env,
        scripted(),
        Some((rig.out.clone(), rig.ws2.clone())),
    );
    assert!(
        native.switch_view(&rig.out, &rig.ws2).is_err(),
        "identity drift holds ambiguously"
    );
    assert!(!native.hidden_claims.contains_key(&rig.leaving));
    assert!(native.take_hidden_seeds().is_empty());
}

/// Trace-only refusal diagnostics for pre-primitive `Ok(false)` focus
/// branches: scope, hosted child, `classify_focus`, focus-write veto,
/// and move/size veto.
/// Each names its gate plus non-sensitive safe state (target
/// visibility/cloak/ledger-hidden at dispatch, foreground identity class);
/// classify additionally carries its reason. Refusal-only, trace-armed only:
/// off-trace and success paths report no detail and probe nothing extra.
#[test]
fn focus_refusal_diag_reports_scope_gate() {
    let mut env = env_with(110_301);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_301, 2301, "proc-301");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    // Nonempty scope naming another basename refuses this member.
    env.state.scope = vec!["other.exe".to_owned()];
    // Foreground already names the refused target.
    S_FG.with(|m| *m.borrow_mut() = key.hwnd);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.native_return, None);
    assert_eq!(diag.refusal_gate, Some("scope"));
    assert_eq!(diag.refusal_reason, None);
    assert_eq!(diag.target_visible, Some(true));
    assert_eq!(diag.target_cloaked, Some(false));
    assert_eq!(diag.target_hidden, Some(false));
    assert_eq!(diag.fg_identity, Some("target"));
    assert_eq!(diag.gui_before, None);
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
}

/// Persist one owned `above` preimage for the release lane so a gated
/// `write_state` refusal is discriminating: without the fence the release
/// attempts its restore and reports `Threw` on the non-window fixture.
fn script_above_release(
    env: &Env,
    key: &WindowKey,
) -> super::super::super::above_preimage::AbovePreimage {
    let row = super::super::super::above_preimage::AbovePreimage::new(
        key.hwnd,
        key.pid,
        &key.creation,
        "member-tag-1",
        false,
        &env.me.process_creation,
    )
    .expect("row builds");
    super::super::super::above_preimage::persist(&env.dir, &row).expect("preimage persists");
    row
}

#[test]
fn hide_lanes_read_above_preimage_only_for_topmost() {
    use crate::tiling_sys::{above_preimage, trace};
    use std::cell::Cell;
    use std::collections::VecDeque;

    thread_local! {
        static STYLES: RefCell<VecDeque<Option<bool>>> = const { RefCell::new(VecDeque::new()) };
        static ADMITTED: Cell<Option<bool>> = const { Cell::new(None) };
    }
    struct RemoveDir(Option<std::path::PathBuf>);
    impl Drop for RemoveDir {
        fn drop(&mut self) {
            if let Some(dir) = self.0.take() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    let key = win_key(110_441, 2441, "proc-441");
    let expected = identity_of(&key);
    let claim = script_claim(key.hwnd, &expected);
    for batch in [false, true] {
        for (initial, post, tag, bypass, hides) in [
            (Some(false), Some(false), "member-tag-1", Some(false), true),
            (None, None, "member-tag-1", None, false),
            (Some(true), Some(true), "member-tag-1", Some(true), true),
            (Some(true), Some(true), "obsolete-tag", Some(false), false),
            (Some(false), None, "member-tag-1", Some(false), !batch),
        ] {
            let mut remove = RemoveDir(None);
            let mut env = env_with(key.hwnd);
            remove.0 = Some(env.dir.clone());
            admit_member(&mut env, &key, "ws1", "w1", false);
            script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
            let row = above_preimage::AbovePreimage::new(
                key.hwnd,
                key.pid,
                &key.creation,
                tag,
                false,
                &env.me.process_creation,
            )
            .expect("valid preimage");
            above_preimage::persist(&env.dir, &row).expect("persist preimage");
            crate::product_hide::sys::fake::register(
                key.hwnd,
                crate::product_hide::sys::fake::FakeWindow {
                    pid: key.pid,
                    process: expected.clone(),
                    nonce: Some(claim.tag.clone()),
                    member_tag: None,
                    visible: true,
                    iconic: false,
                    maximized: false,
                    alive: true,
                    post_ok: true,
                    defer: false,
                },
            );
            S_ADMIT.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim.clone())));
            S_HIDE.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim.clone())));
            STYLES.with(|s| *s.borrow_mut() = VecDeque::from([initial, post]));
            ADMITTED.set(None);

            let mut prims = scripted();
            prims.read_topmost = |_| STYLES.with(|s| s.borrow_mut().pop_front().unwrap());
            prims.admit = |hwnd, me, expected, tag, allowed| {
                ADMITTED.set(Some(allowed));
                // Model the final classifier's refusal of a band without proof.
                let topmost = STYLES.with(|s| s.borrow().front() == Some(&Some(true)));
                if topmost && !allowed {
                    return Err(AdmitOutcome::Refused);
                }
                (scripted().admit)(hwnd, me, expected, tag, allowed)
            };
            prims.batch_hide_claims = s_batch_hide_gated_moving;
            let mut native = assemble(&mut env, prims);
            trace::cost_begin();
            let hidden = if batch {
                native.hide_windows_batch(&[HideBatchItem {
                    token: "w1".to_owned(),
                    release_foreground: false,
                    fallback: false,
                }]) == [Ok(true)]
            } else {
                native.commit_hide(&key, &expected, false).is_ok()
            };
            let reads = trace::cost_take().above_load_calls;
            crate::product_hide::sys::fake::unregister_all();

            assert_eq!(
                hidden, hides,
                "batch={batch}, initial={initial:?}, post={post:?}, tag={tag}"
            );
            assert_eq!(ADMITTED.get(), bypass);
            assert_eq!(
                STYLES.with(|s| s.borrow().is_empty()),
                batch && initial.is_some() && (bypass == Some(true) || post != Some(true)),
                "the admitted batch must exercise the pre-post gate"
            );
            let expected_reads =
                u64::from(initial == Some(true)) + u64::from(batch && hides && post == Some(true));
            assert_eq!(reads, expected_reads);
        }
    }
}

#[test]
fn write_state_refuses_out_of_scope_above_release() {
    let mut env = env_with(110_401);
    let ws = "ws1".to_owned();
    let key = win_key(110_401, 2401, "proc-401");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    let row = script_above_release(&env, &key);
    // Nonempty scope naming another basename refuses this member at the
    // native fence, before any property write is attempted.
    env.state.scope = vec!["other.exe".to_owned()];
    let mut native = assemble(&mut env, scripted());
    assert_eq!(
        native.write_state("w1", StateProperty::Above, false),
        StateWrite::NotAttempted
    );
    assert!(
        S_TOPMOST_CALLS.with(|m| m.borrow().is_empty()),
        "gated write never reached the topmost setter"
    );
    drop(native);
    assert_eq!(
        super::super::super::above_preimage::load(
            &env.dir,
            key.hwnd,
            key.pid,
            &key.creation,
            "member-tag-1"
        ),
        Some(row.clone()),
        "gated release never touched the owned preimage"
    );
    // Control: with the scope fence lifted the same setup attempts the
    // release (setter refuses the non-window fixture), proving the
    // refusal above came from the scope gate, not the fixture.
    env.state.scope.clear();
    let mut native = assemble(&mut env, scripted());
    assert_eq!(
        native.write_state("w1", StateProperty::Above, false),
        StateWrite::Threw
    );
    assert_eq!(
        S_TOPMOST_CALLS.with(|m| m.borrow().clone()),
        vec![(key.hwnd, false)],
        "control reached the scripted topmost setter exactly once"
    );
}

#[test]
fn write_state_refuses_listed_host_without_hosted_child() {
    let mut env = env_with(110_411);
    let ws = "ws1".to_owned();
    let key = win_key(110_411, 2411, "proc-411");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    let row = script_above_release(&env, &key);
    // The member exe is a listed host; the fixture HWND has no live
    // hosted child (child enumeration fails closed), so the hosted
    // fence refuses before any property write is attempted.
    env.state.scope_hosts = vec![crate::tiling::ScopeHostChild {
        host: "app.exe".to_owned(),
        child: "child.exe".to_owned(),
    }];
    let mut native = assemble(&mut env, scripted());
    assert_eq!(
        native.write_state("w1", StateProperty::Above, false),
        StateWrite::NotAttempted
    );
    assert!(
        S_TOPMOST_CALLS.with(|m| m.borrow().is_empty()),
        "gated write never reached the topmost setter"
    );
    drop(native);
    assert_eq!(
        super::super::super::above_preimage::load(
            &env.dir,
            key.hwnd,
            key.pid,
            &key.creation,
            "member-tag-1"
        ),
        Some(row.clone()),
        "gated release never touched the owned preimage"
    );
    // Control: with no hosted pair the same setup attempts the release.
    env.state.scope_hosts.clear();
    let mut native = assemble(&mut env, scripted());
    assert_eq!(
        native.write_state("w1", StateProperty::Above, false),
        StateWrite::Threw
    );
    assert_eq!(
        S_TOPMOST_CALLS.with(|m| m.borrow().clone()),
        vec![(key.hwnd, false)],
        "control reached the scripted topmost setter exactly once"
    );
}

#[test]
fn focus_refuses_listed_host_without_hosted_child() {
    let mut env = env_with(110_421);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_421, 2421, "proc-421");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    // The observed member exe is a listed host with no live hosted
    // child: the fixture HWND enumerates none, failing the fence
    // closed before the focus primitive runs.
    env.state.scope_hosts = vec![crate::tiling::ScopeHostChild {
        host: "app.exe".to_owned(),
        child: "child.exe".to_owned(),
    }];
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.native_return, None);
    assert_eq!(diag.refusal_gate, Some("hosted"));
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
    drop(native);
    // Control: with no hosted pair the same setup reaches the primitive.
    env.state.scope_hosts.clear();
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(true));
    assert!(diag.primitive_called);
    assert_eq!(
        S_FOCUS_CALLS.with(|m| m.borrow().clone()),
        vec![key.hwnd],
        "exactly one focus attempt once the hosted fence lifts"
    );
}

#[test]
fn write_intent_storage_refuses_scope_and_hosted_fence_failures() {
    let mut env = env_with(110_431);
    let ws = "ws1".to_owned();
    let key = win_key(110_431, 2431, "proc-431");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    let float_on = || Some(tiler_core::intent_data::IntentData::new(Some(true), None));
    let float_off = || Some(tiler_core::intent_data::IntentData::new(Some(false), None));
    // Control: unfenced, the slot write lands through the fake lane.
    let mut native = assemble(&mut env, scripted());
    native
        .write_intent_storage("w1", float_on())
        .expect("store intent");
    assert_eq!(native.read_intent_storage("w1").unwrap().float, Some(true));
    drop(native);
    // Hosted fence: listed host without a live hosted child refuses the
    // window-property mutation and leaves the stored slot untouched.
    env.state.scope_hosts = vec![crate::tiling::ScopeHostChild {
        host: "app.exe".to_owned(),
        child: "child.exe".to_owned(),
    }];
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.write_intent_storage("w1", float_off()), Err(()));
    assert_eq!(
        native.read_intent_storage("w1").unwrap().float,
        Some(true),
        "hosted-refused intent write never reached the slot"
    );
    drop(native);
    // Scope fence: same refusal on an out-of-scope member.
    env.state.scope_hosts.clear();
    env.state.scope = vec!["other.exe".to_owned()];
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.write_intent_storage("w1", float_off()), Err(()));
    assert_eq!(
        native.read_intent_storage("w1").unwrap().float,
        Some(true),
        "scope-refused intent write never reached the slot"
    );
    drop(native);
    // Control: with both fences lifted the write lands again.
    env.state.scope.clear();
    let mut native = assemble(&mut env, scripted());
    native
        .write_intent_storage("w1", float_off())
        .expect("store intent once fences lift");
    assert_eq!(native.read_intent_storage("w1").unwrap().float, Some(false));
}

#[test]
fn focus_refusal_diag_reports_classify_reason() {
    let mut env = env_with(110_302);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_302, 2302, "proc-302");
    admit_member(&mut env, &key, &ws, "w1", false);
    let mut facts = plain_facts();
    facts.tool_window = true;
    script_live(&key, "w1", rect(0, 0, 800, 600), facts);
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("classify-focus"));
    assert_eq!(diag.refusal_reason, Some("tool"));
    assert_eq!(diag.target_visible, Some(true));
    assert_eq!(diag.target_cloaked, Some(false));
    assert_eq!(diag.target_hidden, Some(false));
    // No foreground anywhere: the null class, never a guess.
    assert_eq!(diag.fg_identity, Some("none"));
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
}

#[test]
fn focus_refusal_diag_reports_focus_write_veto() {
    let mut env = env_with(110_303);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_303, 2303, "proc-303");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    // Live fullscreen competitor holds the foreground.
    let fg_key = win_key(110_304, 2304, "proc-304");
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            fg_key.hwnd,
            observed_for(&fg_key, "fg", rect(0, 0, 1920, 1080), fg_facts),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(fg_key.hwnd, fg_key.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(fg_key.hwnd));
    S_FG.with(|m| *m.borrow_mut() = fg_key.hwnd);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.refusal_reason, None);
    assert_eq!(diag.target_visible, Some(true));
    assert_eq!(diag.target_cloaked, Some(false));
    assert_eq!(diag.target_hidden, Some(false));
    assert_eq!(diag.fg_identity, Some("other"));
    // Gate-time attribution replays the veto's own sample: readable
    // fullscreen nonshell fixture app, relation `other` like the
    // post-veto sample here (they diverge only on a mid-call race).
    assert_eq!(diag.fg_gate_identity, Some("other"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert_eq!(diag.fg_readable, Some(true));
    assert_eq!(diag.fg_shell, Some(false));
    assert_eq!(diag.fg_fullscreen, Some(true));
    assert_eq!(diag.fg_visible, Some(true));
    assert_eq!(diag.fg_exe.as_deref(), Some("app.exe"));
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
}

/// Gate-time veto attribution: a readable captionless-fullscreen shell
/// foreground (Explorer desktop) vetoes with its gate-time relation plus
/// shell/fullscreen/visibility facts and the exe basename (never a path).
#[test]
fn focus_write_veto_diag_readable_fullscreen_shell() {
    let mut env = env_with(110_320);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_320, 2320, "proc-320");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    let fg_key = win_key(110_321, 2321, "proc-321");
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    fg_facts.shell_kind = crate::tiling::ShellKind::Desktop;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            fg_key.hwnd,
            observed_for_with_exe(
                &fg_key,
                "fg",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Windows\\explorer.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(fg_key.hwnd, fg_key.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(fg_key.hwnd));
    S_FG.with(|m| *m.borrow_mut() = fg_key.hwnd);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_identity, Some("other"));
    assert_eq!(diag.fg_gate_identity, Some("other"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert_eq!(diag.fg_readable, Some(true));
    assert_eq!(diag.fg_shell, Some(true));
    assert_eq!(diag.fg_fullscreen, Some(true));
    assert_eq!(diag.fg_visible, Some(true));
    assert_eq!(diag.fg_exe.as_deref(), Some("explorer.exe"));
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
}

/// Gate-time veto attribution: a readable captionless-fullscreen nonshell
/// foreground (game) vetoes identically except shell/exe, so the next live
/// leg separates shell from game without a class probe.
#[test]
fn focus_write_veto_diag_readable_fullscreen_nonshell() {
    let mut env = env_with(110_322);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_322, 2322, "proc-322");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    let fg_key = win_key(110_323, 2323, "proc-323");
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            fg_key.hwnd,
            observed_for_with_exe(
                &fg_key,
                "fg",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Games\\game.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(fg_key.hwnd, fg_key.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(fg_key.hwnd));
    S_FG.with(|m| *m.borrow_mut() = fg_key.hwnd);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert_eq!(diag.fg_readable, Some(true));
    assert_eq!(diag.fg_shell, Some(false));
    assert_eq!(diag.fg_fullscreen, Some(true));
    assert_eq!(diag.fg_exe.as_deref(), Some("game.exe"));
    assert_eq!(diag.fg_gate_identity, Some("other"));
}

/// Gate-time veto attribution: an invisible unreadable foreign foreground
/// (no observation, no departure) vetoes as `unreadable` with no fg facts.
#[test]
fn focus_write_veto_diag_unreadable_foreign() {
    let mut env = env_with(110_324);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_324, 2324, "proc-324");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    // Foreign foreground: no observation entry and not visible, so the
    // visible read fails Unknown and the hidden lane has no departure.
    S_FG.with(|m| *m.borrow_mut() = 990_324);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_gate_identity, Some("other"));
    assert_eq!(diag.fg_veto_kind, Some("unreadable"));
    assert_eq!(diag.fg_readable, Some(false));
    assert_eq!(diag.fg_shell, None);
    assert_eq!(diag.fg_fullscreen, None);
    assert_eq!(diag.fg_visible, Some(false));
    assert_eq!(diag.fg_exe, None);
}

/// Gate-time veto attribution: a visible-but-unobservable foreign
/// foreground (elevated/foreign-session analogue: visible yet the read
/// fails) vetoes as `unreadable`, never as a departure.
#[test]
fn focus_write_veto_diag_unreadable_visible_foreign() {
    let mut env = env_with(110_325);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_325, 2325, "proc-325");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    // Visible HWND with no observation entry: the visible read fails
    // while `is_visible` still holds, so the veto records `unreadable`
    // before any departure check.
    S_VISIBLE.with(|m| m.borrow_mut().insert(990_325));
    S_FG.with(|m| *m.borrow_mut() = 990_325);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("unreadable"));
    assert_eq!(diag.fg_readable, Some(false));
    assert_eq!(diag.fg_shell, None);
    // The gate's own visibility read rides the detail: visible here.
    assert_eq!(diag.fg_visible, Some(true));
}

/// Gate-time veto attribution: a stale prior hidden claim without a
/// same-pass departure record is `unreadable`, never `hidden-departure`,
/// even with an exact committed claim and fresh hidden facts.
#[test]
fn focus_write_veto_diag_stale_claim_is_unreadable() {
    let mut env = env_with(110_326);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_326, 2326, "proc-326");
    let departed = win_key(110_327, 2327, "proc-327");
    admit_member(&mut env, &target, &ws, "w1", false);
    admit_member(&mut env, &departed, &ws, "w2", false);
    script_live(&target, "w1", rect(0, 0, 800, 600), plain_facts());
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            departed.hwnd,
            observed_for(&departed, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(departed.hwnd, departed.pid));
    S_IDENT.with(|m| m.borrow_mut().insert(departed.hwnd, identity_of(&departed)));
    S_TAG.with(|m| {
        m.borrow_mut()
            .insert(departed.hwnd, "member-tag-1".to_owned())
    });
    env.state.hidden_claims.insert(
        departed.clone(),
        super::super::super::HiddenRecord {
            claim: valid_claim(departed.hwnd, &identity_of(&departed)),
            iconic: false,
        },
    );
    S_FG.with(|m| *m.borrow_mut() = departed.hwnd);
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_gate_identity, Some("other"));
    assert_eq!(diag.fg_veto_kind, Some("unreadable"));
    assert_eq!(diag.fg_readable, Some(false));
    assert_eq!(diag.fg_visible, Some(false));
}

/// Gate-time veto attribution: the same-pass hidden departure with
/// fullscreen hidden facts vetoes as `hidden-departure` carrying the
/// hidden read's facts, proving the departure lane was validated.
#[test]
fn focus_write_veto_diag_hidden_departure_fullscreen() {
    let mut env = env_with(110_328);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    let leaving = win_key(110_328, 2328, "proc-328");
    let entering = win_key(110_329, 2329, "proc-329");
    admit_member(&mut env, &leaving, &ws1, "w1", false);
    admit_member(&mut env, &entering, &ws2, "w2", false);
    env.state.hidden_claims.insert(
        entering.clone(),
        super::super::super::HiddenRecord {
            claim: script_claim(entering.hwnd, &identity_of(&entering)),
            iconic: false,
        },
    );
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            leaving.hwnd,
            observed_for_with_exe(
                &leaving,
                "w1",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Games\\game.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(leaving.hwnd, leaving.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(leaving.hwnd));
    S_TAG.with(|m| {
        m.borrow_mut()
            .insert(leaving.hwnd, "member-tag-1".to_owned())
    });
    S_IDENT.with(|m| m.borrow_mut().insert(leaving.hwnd, identity_of(&leaving)));
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            entering.hwnd,
            observed_for(&entering, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(entering.hwnd, entering.pid));
    for key in [&leaving, &entering] {
        S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
        S_ADMIT.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(key))))
        });
        S_HIDE.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(valid_claim(key.hwnd, &identity_of(key))))
        });
        S_REVEAL.with(|m| m.borrow_mut().insert(key.hwnd, Ok(Revealed::Shown)));
    }
    S_IDENT.with(|m| m.borrow_mut().insert(entering.hwnd, identity_of(&entering)));
    S_FG.with(|m| *m.borrow_mut() = leaving.hwnd);
    env.state.applied_views.insert(out.clone(), ws1.clone());
    let mut native =
        assemble_with_views(&mut env, moving_prims(), Some((out.clone(), ws2.clone())));
    assert_eq!(native.switch_view_nonactivating(&out, &ws2), Ok(true));
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w2");
    assert_eq!(outcome, Ok(false));
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_gate_identity, Some("other"));
    assert_eq!(diag.fg_veto_kind, Some("hidden-departure"));
    assert_eq!(diag.fg_readable, Some(false));
    assert_eq!(diag.fg_fullscreen, Some(true));
    assert_eq!(diag.fg_visible, Some(false));
    assert_eq!(diag.fg_exe.as_deref(), Some("game.exe"));
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
}

/// Gate-time vs post-veto race: the foreground moves between the veto's
/// own sample and the diagnostic sample, so the gate-time relation keeps
/// the veto's `other` while the post-veto sample reads `target`.
#[test]
fn focus_write_veto_diag_gate_time_beats_later_sample() {
    let mut env = env_with(110_330);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_330, 2330, "proc-330");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    let fg_key = win_key(110_331, 2331, "proc-331");
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            fg_key.hwnd,
            observed_for(&fg_key, "fg", rect(0, 0, 1920, 1080), fg_facts),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(fg_key.hwnd, fg_key.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(fg_key.hwnd));
    // The veto's own sample sees the fullscreen competitor; the later
    // post-veto helper sample sees the target (foreground raced home).
    // The readable-fullscreen path takes exactly one gate read, then the
    // single diagnostic sample.
    S_FG_SEQ.with(|m| *m.borrow_mut() = vec![fg_key.hwnd, key.hwnd]);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert_eq!(diag.refusal_gate, Some("focus-write-veto"));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert_eq!(diag.fg_gate_identity, Some("other"));
    assert_eq!(diag.fg_identity, Some("target"));
}

/// Trace gating for the gate-time detail: off-trace vetoes and traced
/// successes carry no gate-time fields and probe nothing extra.
#[test]
fn focus_write_veto_diag_gate_detail_trace_gated() {
    // Off-trace veto: identical refusal outcome with no gate-time detail.
    let mut env = env_with(110_332);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_332, 2332, "proc-332");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    let fg_key = win_key(110_333, 2333, "proc-333");
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            fg_key.hwnd,
            observed_for(&fg_key, "fg", rect(0, 0, 1920, 1080), fg_facts),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(fg_key.hwnd, fg_key.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(fg_key.hwnd));
    S_FG.with(|m| *m.borrow_mut() = fg_key.hwnd);
    let mut native = assemble(&mut env, scripted());
    let before = S_FG_CALLS.with(|m| *m.borrow());
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert_eq!(diag.refusal_gate, None);
    assert_eq!(diag.fg_gate_identity, None);
    assert_eq!(diag.fg_veto_kind, None);
    assert_eq!(diag.fg_readable, None);
    assert_eq!(diag.fg_shell, None);
    assert_eq!(diag.fg_fullscreen, None);
    assert_eq!(diag.fg_visible, None);
    assert_eq!(diag.fg_exe, None);
    let off_trace_reads = S_FG_CALLS.with(|m| *m.borrow()) - before;
    // Traced veto: the same gate reads plus exactly one diagnostic
    // sample; the gate-time detail rides without any further probe.
    let mut env = env_with(110_334);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_334, 2334, "proc-334");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    let fg_key = win_key(110_335, 2335, "proc-335");
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            fg_key.hwnd,
            observed_for(&fg_key, "fg", rect(0, 0, 1920, 1080), fg_facts),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(fg_key.hwnd, fg_key.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(fg_key.hwnd));
    S_FG.with(|m| *m.borrow_mut() = fg_key.hwnd);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let before = S_FG_CALLS.with(|m| *m.borrow());
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert_eq!(diag.fg_veto_kind, Some("readable-fullscreen"));
    assert_eq!(diag.fg_gate_identity, Some("other"));
    assert_eq!(
        S_FG_CALLS.with(|m| *m.borrow()) - before,
        off_trace_reads + 1,
        "traced focus-write veto adds only the one diagnostic sample"
    );
    // Traced success: no refusal detail at all.
    let mut env = env_with(110_336);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_337, 2337, "proc-337");
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w2");
    assert_eq!(outcome, Ok(true));
    assert_eq!(diag.refusal_gate, None);
    assert_eq!(diag.fg_gate_identity, None);
    assert_eq!(diag.fg_veto_kind, None);
    assert_eq!(diag.fg_exe, None);
}

/// Storage minimality: the gate-time stash stays `None` on a traced
/// success (readable non-fullscreen pass) and on any off-trace veto.
/// Diagnostics-only means no exe allocation and no stored detail outside
/// a traced refusal.
#[test]
fn focus_veto_detail_none_on_success_and_off_trace() {
    // Traced success: readable non-fullscreen foreground passes, and no
    // gate-time detail is stored (this is the former exe-allocation site).
    let mut env = env_with(110_340);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let other = win_key(110_339, 2339, "proc-339");
    let target = win_key(110_340, 2340, "proc-340");
    admit_member(&mut env, &other, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&other, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = other.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w2");
    assert_eq!(outcome, Ok(true));
    assert_eq!(diag.fg_gate_identity, None);
    assert_eq!(diag.fg_veto_kind, None);
    assert_eq!(diag.fg_exe, None);
    assert!(
        native.focus_veto_detail.is_none(),
        "traced success must store no gate-time detail"
    );
    // Off-trace veto: readable fullscreen refuses, and no gate-time
    // detail is stored either.
    let mut env = env_with(110_341);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_341, 2341, "proc-341");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    let fg_key = win_key(110_342, 2342, "proc-342");
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            fg_key.hwnd,
            observed_for(&fg_key, "fg", rect(0, 0, 1920, 1080), fg_facts),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(fg_key.hwnd, fg_key.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(fg_key.hwnd));
    S_FG.with(|m| *m.borrow_mut() = fg_key.hwnd);
    let mut native = assemble(&mut env, scripted());
    let (outcome, _) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(
        native.focus_veto_detail.is_none(),
        "off-trace veto must store no gate-time detail"
    );
}

/// Builder laziness: `note_focus_veto` runs its payload builder only
/// when trace is armed. This observes invocation itself, proving
/// off-trace never builds the payload (no exe allocation) rather than
/// merely discarding a prebuilt value.
#[test]
fn note_focus_veto_builds_only_when_traced() {
    use super::super::FocusWriteVetoDetail;
    let mut env = env_with(110_343);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_343, 2343, "proc-343");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    let built = std::cell::RefCell::new(false);
    let builder = || {
        *built.borrow_mut() = true;
        FocusWriteVetoDetail {
            gate_identity: "other",
            kind: "unreadable",
            readable: false,
            ..FocusWriteVetoDetail::default()
        }
    };
    // Off-trace: the builder never runs and nothing is stored.
    native.note_focus_veto(builder);
    assert!(
        !*built.borrow(),
        "off-trace must not invoke the payload builder"
    );
    assert!(native.focus_veto_detail.is_none());
    // Traced: the builder runs exactly once and the detail is stored.
    // (`builder` moved above, so rebuild an identical one here.)
    native.set_diagnostics_trace(true);
    native.note_focus_veto(|| {
        *built.borrow_mut() = true;
        FocusWriteVetoDetail {
            gate_identity: "other",
            kind: "unreadable",
            readable: false,
            ..FocusWriteVetoDetail::default()
        }
    });
    assert!(*built.borrow());
    assert!(native.focus_veto_detail.is_some());
}

#[test]
fn focus_refusal_diag_reports_move_size_veto() {
    let mut env = env_with(110_305);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_305, 2305, "proc-305");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    // A ledger-hidden target still dispatches no setter while its thread
    // runs a move/size loop: the hidden-at-dispatch flag reads true.
    env.state.hidden_claims.insert(
        key.clone(),
        super::super::super::HiddenRecord {
            claim: valid_claim(key.hwnd, &identity_of(&key)),
            iconic: false,
        },
    );
    S_MOVE_SIZE.with(|m| m.borrow_mut().insert(key.hwnd, Some(true)));
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("move-size-veto"));
    assert_eq!(diag.refusal_reason, None);
    assert_eq!(diag.target_visible, Some(true));
    assert_eq!(diag.target_cloaked, Some(false));
    assert_eq!(diag.target_hidden, Some(true));
    assert_eq!(diag.fg_identity, Some("none"));
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
    S_MOVE_SIZE.with(|m| m.borrow_mut().remove(&key.hwnd));
}

#[test]
fn focus_refusal_diag_off_trace_reports_no_detail() {
    let mut env = env_with(110_306);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_306, 2306, "proc-306");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_MOVE_SIZE.with(|m| m.borrow_mut().insert(key.hwnd, Some(true)));
    // Trace off: identical refusal outcome with no diagnostic detail.
    let mut native = assemble(&mut env, scripted());
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, None);
    assert_eq!(diag.refusal_reason, None);
    assert_eq!(diag.target_visible, None);
    assert_eq!(diag.target_cloaked, None);
    assert_eq!(diag.target_hidden, None);
    assert_eq!(diag.fg_identity, None);
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
    S_MOVE_SIZE.with(|m| m.borrow_mut().remove(&key.hwnd));
}

#[test]
fn focus_refusal_diag_success_reports_no_detail() {
    let mut env = env_with(110_307);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_307, 2307, "proc-307");
    let target = win_key(110_308, 2308, "proc-308");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    // Trace armed: the accepted setter still carries no refusal detail,
    // with exactly one setter attempt and no synthetic input.
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w2");
    assert_eq!(outcome, Ok(true));
    assert!(diag.primitive_called);
    assert_eq!(diag.refusal_gate, None);
    assert_eq!(diag.refusal_reason, None);
    assert_eq!(diag.target_visible, None);
    assert_eq!(diag.target_cloaked, None);
    assert_eq!(diag.target_hidden, None);
    assert_eq!(diag.fg_identity, None);
    assert_eq!(
        S_FOCUS_CALLS.with(|m| m.borrow().clone()),
        vec![target.hwnd]
    );
}

#[test]
fn focus_refusal_diag_reports_cloaked_target() {
    // Cloak engages after admission: the target still observes (visible
    // lane) but classifies `cloaked`, so the refusal carries the reason
    // with the cloaked target bit set.
    let mut env = env_with(110_309);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_309, 2309, "proc-309");
    admit_member(&mut env, &key, &ws, "w1", false);
    let mut facts = plain_facts();
    facts.cloaked = true;
    script_live(&key, "w1", rect(0, 0, 800, 600), facts);
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("classify-focus"));
    assert_eq!(diag.refusal_reason, Some("cloaked"));
    assert_eq!(diag.target_visible, Some(true));
    assert_eq!(diag.target_cloaked, Some(true));
    assert_eq!(diag.target_hidden, Some(false));
    assert_eq!(diag.fg_identity, Some("none"));
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
}

#[test]
fn focus_refusal_diag_reports_raced_invisible_target() {
    // Production hide race (`observe.rs`: the visible gate passes, then the
    // facts re-read observes the window hidden): the observation succeeds
    // with `visible: false` facts, so `classify-focus` refuses with reason
    // `hidden` and the diag reports the raced target bit. A fully hidden
    // window that fails the observation gate instead takes the `Err`
    // branch, never `Ok(false)`: no test fabricates that path.
    let mut env = env_with(110_310);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_310, 2310, "proc-310");
    admit_member(&mut env, &key, &ws, "w1", false);
    let mut facts = plain_facts();
    facts.visible = false;
    script_live(&key, "w1", rect(0, 0, 800, 600), facts);
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.refusal_gate, Some("classify-focus"));
    assert_eq!(diag.refusal_reason, Some("hidden"));
    assert_eq!(diag.target_visible, Some(false));
    assert_eq!(diag.target_cloaked, Some(false));
    assert_eq!(diag.target_hidden, Some(false));
    assert_eq!(diag.fg_identity, Some("none"));
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
}

/// Foreground probe budget: the diagnostic sample is the only trace-gated
/// read. Off-trace refusals and success (traced or not) add zero reads;
/// a traced refusal adds exactly one on top of the vetoes' own reads.
#[test]
fn focus_refusal_diag_foreground_probe_budget() {
    fn fg_calls() -> u64 {
        S_FG_CALLS.with(|m| *m.borrow())
    }
    // Scope branch: no veto reads at all.
    let mut env = env_with(110_311);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_311, 2311, "proc-311");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    env.state.scope = vec!["other.exe".to_owned()];
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window_traced("w1").0, Ok(false));
    assert_eq!(fg_calls(), 0, "off-trace scope refusal probes nothing");
    let mut env = env_with(110_312);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_312, 2312, "proc-312");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    env.state.scope = vec!["other.exe".to_owned()];
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert_eq!(diag.refusal_gate, Some("scope"));
    assert_eq!(fg_calls(), 1, "traced scope refusal adds one sample");
    // Move/size branch: the traced refusal adds exactly one read over the
    // veto's own reads, whatever those are.
    let mut env = env_with(110_313);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_313, 2313, "proc-313");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_MOVE_SIZE.with(|m| m.borrow_mut().insert(key.hwnd, Some(true)));
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window_traced("w1").0, Ok(false));
    let veto_reads = fg_calls();
    let mut env = env_with(110_314);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_314, 2314, "proc-314");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_MOVE_SIZE.with(|m| m.borrow_mut().insert(key.hwnd, Some(true)));
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    assert_eq!(native.focus_window_traced("w1").0, Ok(false));
    assert_eq!(
        fg_calls(),
        veto_reads + 1,
        "traced veto refusal adds one sample"
    );
    S_MOVE_SIZE.with(|m| {
        m.borrow_mut().remove(&110_313);
        m.borrow_mut().remove(&key.hwnd);
    });
    // Success: trace arming adds no reads (vetoes read identically either
    // way, and the accepted path takes no sample).
    let mut env = env_with(110_315);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_316, 2316, "proc-316");
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window_traced("w2").0, Ok(true));
    let untraced_reads = fg_calls();
    let mut env = env_with(110_317);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_318, 2318, "proc-318");
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    assert_eq!(native.focus_window_traced("w2").0, Ok(true));
    assert_eq!(fg_calls(), untraced_reads, "trace adds no reads on success");
}
