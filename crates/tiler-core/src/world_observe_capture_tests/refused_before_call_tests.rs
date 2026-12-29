//! Refused-before-call (`MemberDisposition::RefusedBeforeCall`) settlement:
//! exact-correlation, predecessor/policy eligibility, follow-binding
//! retirement (focusless, newer-selection, shared, held-recovery), and
//! external-third-view controls over the parent module's host rig.

use super::*;

fn refused_before_call_native_ref(output: &str, native: &str) -> WorkspaceRef {
    WorkspaceRef::Native {
        output: OutputId(output.to_owned()),
        workspace: crate::ids::NativeWorkspaceId::parse(native).expect("native id"),
    }
}

fn refused_before_call_attempt(
    operation_id: &str,
    window: &str,
    target_output: &str,
    target_workspace: &str,
    pre: Option<WorkspaceRef>,
    post: Option<WorkspaceRef>,
) -> MemberAttempt {
    MemberAttempt {
        operation_id: operation_id.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId(target_output.to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: crate::world_report::MemberDisposition::RefusedBeforeCall,
        pre,
        post,
        attempt_ms: 0,
    }
}

fn refused_before_call_exact_attempt(target: &str) -> MemberAttempt {
    refused_before_call_attempt(
        "op-2",
        "win-a",
        "out-a",
        target,
        None,
        Some(refused_before_call_native_ref("out-a", "na1")),
    )
}

/// Ambiguous called evidence for the rig's follow send: the write was
/// called and accepted but its readback (`post`) is unreadable, so it
/// neither proves arrival nor proves refusal. Settlement latches the
/// flight held on this report alone, through the production path.
fn refused_before_call_ambiguous_attempt(target: &str) -> MemberAttempt {
    MemberAttempt {
        operation_id: "op-2".to_owned(),
        window: WindowId("win-a".to_owned()),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: target.to_owned(),
        disposition: crate::world_report::MemberDisposition::Called(
            crate::world_report::FrameSetter::Accepted,
        ),
        pre: Some(refused_before_call_native_ref("out-a", "na1")),
        post: None,
        attempt_ms: 0,
    }
}

fn assert_held_flight(engine: &WorldEngine, context: &str) {
    let row = engine
        .world
        .settlement
        .retained
        .iter()
        .find(|row| row.target.operation_id == "op-2")
        .unwrap_or_else(|| panic!("{context}: follow flight retained"));
    assert!(
        row.target.held,
        "{context}: production latch held the flight"
    );
}

fn assert_logical_view(engine: &WorldEngine, output: &str, logical: &str, context: &str) {
    assert_eq!(
        engine.world.workspace.views.get(output).map(String::as_str),
        Some(logical),
        "{context}: logical view of {output}"
    );
}

/// Boot one host-owned output, then issue a follow send of `win-a` to the
/// workspace bound to `target_native` (operation `op-2`). Returns the
/// engine, the source home, and the logical target workspace id.
fn refused_before_call_rig_with(
    order: &[&str],
    target_native: &str,
) -> (WorldEngine, DomainKey, String) {
    let mut engine = engine_settle_host();
    let screens = || vec![host_screen("out-a", 0, "a")];
    let natives = || vec![host_native("out-a", order, order[0])];
    let windows = || {
        vec![
            host_fact("win-a", "out-a", 0, order[0]),
            host_fact("peer-a", "out-a", 100, order[0]),
        ]
    };
    let boot = host_accepted(
        &mut engine,
        &host_report(1, screens(), natives(), windows(), "win-a", None),
    );
    let home = host_home(&engine, "win-a");
    let target = boot
        .workspaces
        .iter()
        .find(|row| row.native_binding.as_deref() == Some(target_native))
        .expect("bound target")
        .id
        .clone();
    let sent = host_accepted(
        &mut engine,
        &host_report(
            2,
            screens(),
            natives(),
            windows(),
            "win-a",
            Some((
                2,
                WorldCommand::Send {
                    window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                    target_output: OutputId("out-a".to_owned()),
                    target_workspace: WorkspaceId(target.clone()),
                    follow: true,
                },
            )),
        ),
    );
    assert!(
        sent.transfers.iter().any(|t| t.operation_id == "op-2"),
        "follow send retained: {:?}",
        sent.transfers
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .any(|binding| binding.parent_op == "op-2"),
        "the send issued a follow binding: {:?}",
        engine.world.settlement.retained_selection
    );
    (engine, home, target)
}

fn refused_before_call_rig() -> (WorldEngine, DomainKey, String) {
    refused_before_call_rig_with(&["na1", "na2"], "na2")
}

fn refused_before_call_raced(seq: u64, attempt: MemberAttempt) -> WorldReportV4 {
    let mut raced = host_report(
        seq,
        vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
        vec![
            host_native("out-a", &["na1", "na2"], "na1"),
            host_native("out-b", &["nb1", "nb2"], "nb1"),
        ],
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ],
        "win-a",
        None,
    );
    raced.member_attempts = vec![attempt];
    raced
}

fn refused_before_call_binding_rev(engine: &WorldEngine, parent_op: &str) -> u64 {
    engine
        .world
        .settlement
        .retained_selection
        .values()
        .find(|binding| binding.parent_op == parent_op)
        .unwrap_or_else(|| panic!("binding {parent_op} retained"))
        .rev
}

#[test]
fn host_send_refused_before_call_settles_only_with_exact_complete_source() {
    for name in [
        "exact",
        "incomplete",
        "incomplete-screen",
        "wrong-space-post",
        "missing-post",
        "non-null-pre",
        "wrong-op",
        "wrong-window",
        "wrong-target-output",
        "wrong-target-workspace",
        "wrong-post-output",
        "logical-post",
        "minimized-fact",
    ] {
        let (mut engine, home, target) = refused_before_call_rig();
        let binding_rev = refused_before_call_binding_rev(&engine, "op-2");
        let mut raced = refused_before_call_raced(3, refused_before_call_exact_attempt(&target));
        match name {
            "incomplete" => raced.inventory_complete = false,
            "incomplete-screen" => raced.screens[0].complete = false,
            "minimized-fact" => raced.windows[0].minimized = Some(true),
            _ => {}
        }
        {
            let attempt = &mut raced.member_attempts[0];
            match name {
                "wrong-space-post" => {
                    attempt.post = Some(refused_before_call_native_ref("out-a", "na2"))
                }
                "missing-post" => attempt.post = None,
                "non-null-pre" => {
                    attempt.pre = Some(refused_before_call_native_ref("out-a", "na1"))
                }
                "wrong-op" => attempt.operation_id = "op-99".to_owned(),
                "wrong-window" => attempt.window = WindowId("peer-a".to_owned()),
                "wrong-target-output" => attempt.target_output = OutputId("out-b".to_owned()),
                "wrong-target-workspace" => attempt.target_workspace = home.workspace.0.clone(),
                "wrong-post-output" => {
                    attempt.post = Some(refused_before_call_native_ref("out-b", "nb1"))
                }
                "logical-post" => {
                    attempt.post = Some(WorkspaceRef::Logical {
                        output: OutputId("out-a".to_owned()),
                        workspace: WorkspaceId(home.workspace.0.clone()),
                    })
                }
                _ => {}
            }
        }
        let reply = host_accepted(&mut engine, &raced);
        let pending = reply.transfers.iter().any(|t| t.operation_id == "op-2");
        assert_eq!(pending, name != "exact", "{name}: {:?}", reply.transfers);
        if name == "exact" {
            assert_eq!(host_home(&engine, "win-a"), home, "rolled back to source");
            assert_eq!(
                reply
                    .outputs
                    .iter()
                    .find(|row| row.output == OutputId("out-a".to_owned()))
                    .expect("source output")
                    .logical_view
                    .as_ref(),
                Some(&home.workspace.0),
            );
            // The follow's explicit focus retires with its refused parent.
            // A separate automatic-admission request may re-emit for the
            // rolled-back source home exactly as the called-refusal control
            // does; it is not this send's follow grant.
            assert!(
                reply
                    .focus_request
                    .as_ref()
                    .is_none_or(|focus| focus.cause != FocusRequestCause::ExplicitCommand
                        && focus.cmd_seq != Some(2)),
                "refusal retires the follow focus: {:?}",
                reply.focus_request,
            );
            assert!(
                reply.switch_settled.is_empty(),
                "refusal is not selection arrival"
            );
            assert!(
                engine
                    .world
                    .settlement
                    .retained_selection
                    .values()
                    .all(|binding| binding.parent_op != "op-2"),
                "the refused follow binding retired"
            );
            assert!(
                engine
                    .world
                    .settlement
                    .selection_scopes
                    .values()
                    .all(|scope| scope.rev != binding_rev),
                "the refused follow scope retired"
            );
            assert!(
                engine
                    .world
                    .settlement
                    .selection_targets
                    .values()
                    .all(|entry| entry.rev != binding_rev),
                "the refused follow targets retired"
            );
            let mut retry_report = raced.clone();
            retry_report.observation_seq = 4;
            retry_report.request_seq = 4;
            retry_report.request_id = "req-4".to_owned();
            retry_report.member_attempts.clear();
            retry_report.command_seq = Some(3);
            retry_report.command = Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(target.clone()),
                follow: true,
            });
            let retry = host_accepted(&mut engine, &retry_report);
            assert!(
                retry.transfers.iter().any(|t| t.operation_id == "op-3"),
                "a fresh send re-issues after settlement: {:?}",
                retry.transfers
            );
        }
    }
}

#[test]
fn host_send_refused_before_call_unrelated_newer_selection_survives() {
    let (mut engine, home, target) = refused_before_call_rig();
    // Introduce the unrelated second output, then issue a newer explicit
    // selection there to its non-current workspace. That selection mints
    // its own parent binding and revision, independent of the send's
    // follow binding on out-a.
    host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("peer-a", "out-a", 100, "na1"),
            ],
            "win-a",
            None,
        ),
    );
    let newer_workspace = engine
        .world
        .workspace
        .mapping
        .get("out-b")
        .and_then(|ring| ring.get(1))
        .expect("out-b second logical workspace")
        .clone();
    host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("peer-a", "out-a", 100, "na1"),
            ],
            "win-a",
            Some((
                4,
                WorldCommand::SelectWorkspace {
                    output: OutputId("out-b".to_owned()),
                    workspace: WorkspaceId(newer_workspace),
                },
            )),
        ),
    );
    let newer_parents: Vec<&str> = engine
        .world
        .settlement
        .retained_selection
        .values()
        .map(|binding| binding.parent_op.as_str())
        .collect();
    assert!(
        newer_parents.contains(&"op-4"),
        "newer selection issued its own binding: {newer_parents:?} in {:?}",
        engine.world.settlement.retained_selection
    );
    let newer_rev = refused_before_call_binding_rev(&engine, "op-4");
    let reply = host_accepted(
        &mut engine,
        &refused_before_call_raced(5, refused_before_call_exact_attempt(&target)),
    );
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "the refused send settled: {:?}",
        reply.transfers
    );
    assert_eq!(host_home(&engine, "win-a"), home);
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .any(|binding| binding.parent_op == "op-4"),
        "the unrelated newer selection binding survives: {:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        engine
            .world
            .settlement
            .selection_scopes
            .values()
            .any(|scope| scope.rev == newer_rev),
        "the newer selection scope survives"
    );
}

#[test]
fn host_send_refused_before_call_external_third_view_survives() {
    let (mut engine, home, target) = refused_before_call_rig_with(&["na1", "na2", "na3"], "na2");
    let mut raced = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2", "na3"], "na3")],
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ],
        "win-a",
        None,
    );
    raced.member_attempts = vec![refused_before_call_exact_attempt(&target)];
    let reply = host_accepted(&mut engine, &raced);
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "the refused send settled: {:?}",
        reply.transfers
    );
    assert_eq!(
        host_home(&engine, "win-a"),
        home,
        "membership rolls back to the observed source home"
    );
    let third = reply
        .workspaces
        .iter()
        .find(|row| row.native_binding.as_deref() == Some("na3"))
        .expect("third workspace row")
        .id
        .clone();
    assert_ne!(third, home.workspace.0);
    assert_ne!(third, target);
    assert_eq!(
        reply
            .outputs
            .iter()
            .find(|row| row.output == OutputId("out-a".to_owned()))
            .expect("source output")
            .logical_view
            .as_ref(),
        Some(&third),
        "the view adopts the observed third native current, not the membership home or target"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the refused follow binding retired"
    );
}

#[test]
fn host_send_refused_before_call_focusless_follow_retires() {
    let (mut engine, home, target) = refused_before_call_rig();
    // A focusless (or already-retired-effect) follow binding carries no
    // effect; parent-scoped cleanup must still retire it and its rev scope.
    let binding = engine
        .world
        .settlement
        .retained_selection
        .values_mut()
        .find(|binding| binding.parent_op == "op-2")
        .expect("follow binding");
    binding.effect = None;
    let binding_rev = binding.rev;
    let reply = host_accepted(
        &mut engine,
        &refused_before_call_raced(3, refused_before_call_exact_attempt(&target)),
    );
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "the refused send settled: {:?}",
        reply.transfers
    );
    assert_eq!(host_home(&engine, "win-a"), home);
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the focusless follow binding retired"
    );
    assert!(
        engine
            .world
            .settlement
            .selection_scopes
            .values()
            .all(|scope| scope.rev != binding_rev),
        "the focusless follow scope retired"
    );
    assert!(
        engine
            .world
            .settlement
            .selection_targets
            .values()
            .all(|entry| entry.rev != binding_rev),
        "the focusless follow targets retired"
    );
}

#[test]
fn host_send_refused_before_call_policy_and_predecessor_constraints() {
    for name in [
        "policy",
        "predecessor",
        "predecessor-overflow",
        "proven-predecessor-prunes",
        "refused-predecessor-prunes",
        "malformed-refused-predecessor",
    ] {
        let (mut engine, home, target) = refused_before_call_rig();
        {
            let retained = engine
                .world
                .settlement
                .retained
                .iter_mut()
                .find(|row| row.target.operation_id == "op-2")
                .expect("retained send");
            match name {
                "policy" => retained.policy = true,
                "predecessor-overflow" => retained.predecessor_overflowed = true,
                "predecessor"
                | "proven-predecessor-prunes"
                | "refused-predecessor-prunes"
                | "malformed-refused-predecessor" => {
                    let pred_attempt = match name {
                        "proven-predecessor-prunes" => {
                            Some(crate::world_attempts::PropertyAttempt::from_member_attempt(
                                &MemberAttempt {
                                    operation_id: "op-1".to_owned(),
                                    window: WindowId("win-a".to_owned()),
                                    target_output: OutputId("out-a".to_owned()),
                                    target_workspace: target.clone(),
                                    disposition:
                                        crate::world_report::MemberDisposition::AlreadyAtTarget,
                                    pre: Some(refused_before_call_native_ref("out-a", "na2")),
                                    post: Some(refused_before_call_native_ref("out-a", "na2")),
                                    attempt_ms: 0,
                                },
                            ))
                        }
                        "refused-predecessor-prunes" | "malformed-refused-predecessor" => {
                            Some(crate::world_attempts::PropertyAttempt::from_member_attempt(
                                &MemberAttempt {
                                    operation_id: "op-1".to_owned(),
                                    window: WindowId("win-a".to_owned()),
                                    target_output: OutputId("out-a".to_owned()),
                                    target_workspace: target.clone(),
                                    disposition:
                                        crate::world_report::MemberDisposition::RefusedBeforeCall,
                                    pre: (name == "malformed-refused-predecessor")
                                        .then(|| refused_before_call_native_ref("out-a", "na1")),
                                    post: Some(refused_before_call_native_ref("out-a", "na1")),
                                    attempt_ms: 0,
                                },
                            ))
                        }
                        _ => None,
                    };
                    retained.member_predecessors.push((
                        TransferTarget {
                            operation_id: "op-1".to_owned(),
                            kind: TransferKind::Window(WindowId("win-a".to_owned())),
                            target_output: OutputId("out-a".to_owned()),
                            target_workspace: target.clone(),
                            follow: false,
                            held: false,
                        },
                        pred_attempt,
                    ));
                }
                _ => {}
            }
        }
        let reply = host_accepted(
            &mut engine,
            &refused_before_call_raced(3, refused_before_call_exact_attempt(&target)),
        );
        let pending = reply.transfers.iter().any(|t| t.operation_id == "op-2");
        let settled = matches!(
            name,
            "proven-predecessor-prunes" | "refused-predecessor-prunes"
        );
        assert_eq!(pending, !settled, "{name}: {:?}", reply.transfers);
        if settled {
            assert_eq!(host_home(&engine, "win-a"), home, "{name}");
            assert!(
                engine
                    .world
                    .settlement
                    .retained_selection
                    .values()
                    .all(|binding| binding.parent_op != "op-2"),
                "{name}: the settled refusal retires its follow binding"
            );
        } else {
            assert_eq!(
                host_home(&engine, "win-a").workspace.0,
                target,
                "{name}: an ineligible refusal never rolls the optimistic home back"
            );
        }
    }
}

#[test]
fn host_send_refused_before_call_held_recovery_source_retires_follow() {
    let (mut engine, home, target) = refused_before_call_rig();
    // Latch the transfer held (as an ambiguous earlier attempt would), then
    // cross a recovery edge (incomplete -> complete inventory) carrying the
    // correlated no-call refusal at the readable source. The early held
    // adoption path must not skip the follow cleanup.
    {
        let retained = engine
            .world
            .settlement
            .retained
            .iter_mut()
            .find(|row| row.target.operation_id == "op-2")
            .expect("retained send");
        retained.target.held = true;
    }
    let mut gap = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2"], "na1")],
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ],
        "win-a",
        None,
    );
    gap.inventory_complete = false;
    host_accepted(&mut engine, &gap);
    let reply = host_accepted(
        &mut engine,
        &refused_before_call_raced(4, refused_before_call_exact_attempt(&target)),
    );
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "the refused send settled on the recovery edge: {:?}",
        reply.transfers
    );
    assert_eq!(host_home(&engine, "win-a"), home);
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the recovery-adopted refusal still retires its follow binding: {:?}",
        engine.world.settlement.retained_selection
    );
}

#[test]
fn host_send_refused_before_call_shared_follow_retires_all_outputs() {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("generation");
    let boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "nb1"),
            ],
            "win-a",
            None,
        ),
    );
    let home = host_home(&engine, "win-a");
    let target = boot
        .workspaces
        .iter()
        .find(|row| row.native_binding.as_deref() == Some("na2"))
        .expect("bound target")
        .id
        .clone();
    let sent = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "nb1"),
            ],
            "win-a",
            Some((
                2,
                WorldCommand::Send {
                    window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                    target_output: OutputId("out-a".to_owned()),
                    target_workspace: WorkspaceId(target.clone()),
                    follow: true,
                },
            )),
        ),
    );
    assert!(
        sent.transfers.iter().any(|t| t.operation_id == "op-2"),
        "shared follow send retained: {:?}",
        sent.transfers
    );
    let (binding_rev, affected) = {
        let binding = engine
            .world
            .settlement
            .retained_selection
            .values()
            .find(|binding| binding.parent_op == "op-2")
            .expect("shared follow binding");
        (binding.rev, binding.affected.clone())
    };
    assert!(
        !affected.is_empty(),
        "shared follow binding names affected outputs"
    );
    let mut raced = host_report(
        3,
        vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
        vec![
            host_native("out-a", &["na1", "na2"], "na1"),
            host_native("out-b", &["nb1", "nb2"], "nb1"),
        ],
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("win-b", "out-b", 800, "nb1"),
        ],
        "win-a",
        None,
    );
    raced.member_attempts = vec![refused_before_call_exact_attempt(&target)];
    let reply = host_accepted(&mut engine, &raced);
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "the shared refused send settled: {:?}",
        reply.transfers
    );
    assert_eq!(host_home(&engine, "win-a"), home);
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the shared refused follow binding retired"
    );
    for output in &affected {
        assert!(
            engine
                .world
                .settlement
                .selection_scopes
                .get(output)
                .is_none_or(|scope| scope.rev != binding_rev),
            "the {output:?} scope retired with the shared follow binding"
        );
    }
    assert!(
        engine
            .world
            .settlement
            .selection_targets
            .values()
            .all(|entry| entry.rev != binding_rev),
        "shared follow targets retired"
    );
}

#[test]
fn host_send_refused_before_call_superseding_send_settles_after_refused_predecessor() {
    // A (`op-2` -> na2) is refused before call on an incomplete capture
    // (held, attempt retained). Superseding B (`op-3` -> na3) is then
    // refused before call on a complete source observation. A's
    // well-formed no-call attempt is a mechanical no-write fact, so A
    // prunes on supersession instead of fencing B held forever.
    let mut engine = engine_settle_host();
    let screens = || vec![host_screen("out-a", 0, "a")];
    let natives = || vec![host_native("out-a", &["na1", "na2", "na3"], "na1")];
    let windows = || {
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ]
    };
    let boot = host_accepted(
        &mut engine,
        &host_report(1, screens(), natives(), windows(), "win-a", None),
    );
    let home = host_home(&engine, "win-a");
    let target_of = |native: &str| {
        boot.workspaces
            .iter()
            .find(|row| row.native_binding.as_deref() == Some(native))
            .expect("bound target")
            .id
            .clone()
    };
    let send = |workspace: &str| WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: WorkspaceId(workspace.to_owned()),
        follow: false,
    };
    let sent_a = host_accepted(
        &mut engine,
        &host_report(
            2,
            screens(),
            natives(),
            windows(),
            "win-a",
            Some((2, send(&target_of("na2")))),
        ),
    );
    assert!(
        sent_a.transfers.iter().any(|t| t.operation_id == "op-2"),
        "send A retained: {:?}",
        sent_a.transfers
    );
    // A's no-call refusal lands on an incomplete capture: held, with the
    // exact attempt retained as pending evidence for supersession.
    let mut refused_a = host_report(3, screens(), natives(), windows(), "win-a", None);
    refused_a.inventory_complete = false;
    refused_a.member_attempts = vec![refused_before_call_attempt(
        "op-2",
        "win-a",
        "out-a",
        &target_of("na2"),
        None,
        Some(refused_before_call_native_ref("out-a", "na1")),
    )];
    let reply_a = host_accepted(&mut engine, &refused_a);
    assert!(
        reply_a.transfers.iter().any(|t| t.operation_id == "op-2"),
        "send A holds on the incomplete capture: {:?}",
        reply_a.transfers
    );
    {
        let retained_a = engine
            .world
            .settlement
            .retained
            .iter()
            .find(|row| row.target.operation_id == "op-2")
            .expect("retained send A");
        assert!(
            retained_a.pending_member.is_some(),
            "send A's no-call attempt is retained evidence"
        );
    }
    // Superseding send B: A retires into predecessors only if it might
    // have executed; a proven no-call predecessor prunes instead.
    let sent_b = host_accepted(
        &mut engine,
        &host_report(
            4,
            screens(),
            natives(),
            windows(),
            "win-a",
            Some((3, send(&target_of("na3")))),
        ),
    );
    assert!(
        sent_b.transfers.iter().any(|t| t.operation_id == "op-3"),
        "send B retained: {:?}",
        sent_b.transfers
    );
    assert!(
        !sent_b.transfers.iter().any(|t| t.operation_id == "op-2"),
        "send A superseded: {:?}",
        sent_b.transfers
    );
    {
        let retained_b = engine
            .world
            .settlement
            .retained
            .iter()
            .find(|row| row.target.operation_id == "op-3")
            .expect("retained send B");
        assert!(
            retained_b.member_predecessors.is_empty() && !retained_b.predecessor_overflowed,
            "proven no-call predecessor A pruned on supersession: {:?}",
            retained_b.member_predecessors
        );
    }
    // B's own no-call refusal on the complete source observation settles.
    let mut refused_b = host_report(5, screens(), natives(), windows(), "win-a", None);
    refused_b.member_attempts = vec![refused_before_call_attempt(
        "op-3",
        "win-a",
        "out-a",
        &target_of("na3"),
        None,
        Some(refused_before_call_native_ref("out-a", "na1")),
    )];
    let reply_b = host_accepted(&mut engine, &refused_b);
    assert!(
        !reply_b.transfers.iter().any(|t| t.operation_id == "op-3"),
        "superseding send B settles on its no-call refusal: {:?}",
        reply_b.transfers
    );
    assert_eq!(host_home(&engine, "win-a"), home);
}

#[test]
fn host_send_refused_before_call_unreadable_membership_holds() {
    // Staged homing falls back to the optimistic target when membership is
    // unreadable (and under a gesture barrier); independent proof is
    // absent, so a valid no-call refusal must latch the transfer held
    // instead of publishing it as live/re-dispatchable.
    for (name, barrier) in [("unreadable", false), ("unreadable-barrier", true)] {
        let (mut engine, _home, target) = refused_before_call_rig();
        let mut raced = host_report(
            3,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_unknown_fact("win-a", "out-a", 0),
                host_fact("peer-a", "out-a", 100, "na1"),
            ],
            "win-a",
            None,
        );
        raced.gesture_barrier = barrier;
        raced.member_attempts = vec![refused_before_call_exact_attempt(&target)];
        let reply = host_accepted(&mut engine, &raced);
        let reply_transfer = reply
            .transfers
            .iter()
            .find(|t| t.operation_id == "op-2")
            .unwrap_or_else(|| panic!("{name}: refused send in reply"));
        assert!(
            reply_transfer.held,
            "{name}: the consumer-visible reply transfer is held: {reply_transfer:?}"
        );
        let retained = engine
            .world
            .settlement
            .retained
            .iter()
            .find(|row| row.target.operation_id == "op-2")
            .unwrap_or_else(|| panic!("{name}: refused send retained"));
        assert!(
            retained.target.held,
            "{name}: a raw member reply with fallback homing and no \
             independent proof latches held: {retained:?}"
        );
    }
}

#[test]
fn host_send_refused_before_call_called_refused_unreadable_holds() {
    // The same fallback-homing branch on a called refusal: the raw reply
    // is a proven refusal, homing still falls back to the target, and no
    // independent proof exists, so the transfer latches held.
    let (mut engine, _home, target) = refused_before_call_rig();
    let mut raced = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2"], "na1")],
        vec![
            host_unknown_fact("win-a", "out-a", 0),
            host_fact("peer-a", "out-a", 100, "na1"),
        ],
        "win-a",
        None,
    );
    raced.member_attempts = vec![MemberAttempt {
        operation_id: "op-2".to_owned(),
        window: WindowId("win-a".to_owned()),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: target.clone(),
        disposition: crate::world_report::MemberDisposition::Called(FrameSetter::Refused),
        pre: Some(refused_before_call_native_ref("out-a", "na1")),
        post: Some(refused_before_call_native_ref("out-a", "na1")),
        attempt_ms: 0,
    }];
    let reply = host_accepted(&mut engine, &raced);
    let reply_transfer = reply
        .transfers
        .iter()
        .find(|t| t.operation_id == "op-2")
        .expect("called-refused send in reply");
    assert!(
        reply_transfer.held,
        "the consumer-visible reply transfer is held: {reply_transfer:?}"
    );
    let retained = engine
        .world
        .settlement
        .retained
        .iter()
        .find(|row| row.target.operation_id == "op-2")
        .expect("called-refused send retained");
    assert!(
        retained.target.held,
        "called refusal with fallback homing latches held: {retained:?}"
    );
}

#[test]
fn host_send_refused_before_call_other_foreground_retires_focus_and_warp() {
    // Another focused window prevents foreground equality from retiring
    // the request before refusal settlement handles it.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            warp: true,
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            ..Default::default()
        },
        vec![("cursorWarp".to_owned(), RawSettingValue::Bool(true))],
    )
    .expect("generation");
    let screens = || vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")];
    let natives = || {
        vec![
            host_native("out-a", &["na1", "na2"], "na1"),
            host_native("out-b", &["nb1"], "nb1"),
        ]
    };
    let windows = || {
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
            host_fact("win-b", "out-b", 800, "nb1"),
        ]
    };
    let boot = host_accepted(
        &mut engine,
        &host_report(1, screens(), natives(), windows(), "win-a", None),
    );
    let home = host_home(&engine, "win-a");
    let target = boot
        .workspaces
        .iter()
        .find(|row| row.native_binding.as_deref() == Some("na2"))
        .expect("bound target")
        .id
        .clone();
    let mut send_report = host_report(
        2,
        screens(),
        natives(),
        windows(),
        "win-a",
        Some((
            2,
            WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: WorkspaceId(target.clone()),
                follow: true,
            },
        )),
    );
    send_report.cursor = Some((900, 10));
    send_report.pointer_activity = Some(7);
    let sent = host_accepted(&mut engine, &send_report);
    assert!(sent.transfers.iter().any(|t| t.operation_id == "op-2"));
    let focus = engine
        .world
        .focus
        .pending_focus
        .as_ref()
        .expect("the follow send minted a pending focus");
    assert_eq!(focus.cmd_seq, Some(2));
    // The send publishes a held destination, which prevents a warp mint in
    // that turn. Seed the correlated tuple to exercise its retirement.
    engine.world.focus.pending_warp = Some(crate::world_cursor::PendingWarp {
        id: "warp-1".to_owned(),
        target: focus.window_id().expect("window pending").clone(),
        revision: focus.issued_revision,
        output: focus.output.clone(),
        workspace: WorkspaceId(focus.workspace.clone()),
        point: (50, 50),
        pointer_baseline: Some(7),
    });
    // The focused peer is a floating window, so no automatic-admission
    // focus may re-emit for the rolled-back source home either: the
    // refusal reply must carry neither request.
    let mut peer = float_fact("peer-a", "out-a", 100, 100);
    peer.native_workspace = NativeWorkspaceFact::Value("na1".to_owned());
    let mut raced = host_report(
        3,
        screens(),
        natives(),
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            peer,
            host_fact("win-b", "out-b", 800, "nb1"),
        ],
        "peer-a",
        None,
    );
    raced.cursor = Some((900, 10));
    raced.pointer_activity = Some(7);
    raced.member_attempts = vec![refused_before_call_exact_attempt(&target)];
    let reply = host_accepted(&mut engine, &raced);
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "the refused send settled: {:?}",
        reply.transfers
    );
    assert_eq!(host_home(&engine, "win-a"), home);
    assert!(
        reply.focus_request.is_none() && reply.warp_request.is_none(),
        "the refusal publishes neither focus nor warp: focus={:?} warp={:?}",
        reply.focus_request,
        reply.warp_request
    );
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "the correlated pending focus retired: {:?}",
        engine.world.focus.pending_focus
    );
    assert!(
        engine.world.focus.pending_warp.is_none(),
        "the correlated pending warp retired: {:?}",
        engine.world.focus.pending_warp
    );
}

#[test]
fn host_send_refused_before_call_floating_follow_retires_focus_and_warp() {
    // A floating-scope follow mints its explicit focus directly, with no
    // retained-selection binding, so refusal retirement cannot depend on
    // a retired binding revision existing.
    let mut engine = engine_settle_host();
    let screens = || vec![host_screen("out-a", 0, "a")];
    let natives = || vec![host_native("out-a", &["na1", "na2"], "na1")];
    let windows = || {
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ]
    };
    let boot = host_accepted(
        &mut engine,
        &host_report(1, screens(), natives(), windows(), "win-a", None),
    );
    let target = boot
        .workspaces
        .iter()
        .find(|row| row.native_binding.as_deref() == Some("na2"))
        .expect("bound target")
        .id
        .clone();
    // Floating scopes rebuild each run from per-domain tiling modes, so
    // the destination becomes a floating scope through its tiling mode.
    engine.world.workspace.tiling.insert(
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(target.clone()),
        },
        crate::world_report::TilingMode::Floating,
    );
    let sent = host_accepted(
        &mut engine,
        &host_report(
            2,
            screens(),
            natives(),
            windows(),
            "win-a",
            Some((
                2,
                WorldCommand::Send {
                    window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                    target_output: OutputId("out-a".to_owned()),
                    target_workspace: WorkspaceId(target.clone()),
                    follow: true,
                },
            )),
        ),
    );
    assert!(
        sent.transfers.iter().any(|t| t.operation_id == "op-2"),
        "floating follow send retained: {:?}",
        sent.transfers
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "floating follow mints no selection binding: {:?}",
        engine.world.settlement.retained_selection
    );
    let pending = engine
        .world
        .focus
        .pending_focus
        .clone()
        .expect("floating follow minted a pending focus");
    assert_eq!(
        pending.cmd_seq,
        Some(2),
        "floating follow focus carries the send command sequence: {pending:?}"
    );
    let mut raced = host_report(3, screens(), natives(), windows(), "peer-a", None);
    raced.member_attempts = vec![refused_before_call_exact_attempt(&target)];
    let reply = host_accepted(&mut engine, &raced);
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "the floating refused send settled: {:?}",
        reply.transfers
    );
    assert!(
        reply.focus_request.is_none() && reply.warp_request.is_none(),
        "the floating refusal publishes neither focus nor warp: focus={:?} warp={:?}",
        reply.focus_request,
        reply.warp_request
    );
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "the floating follow pending focus retired: {:?}",
        engine.world.focus.pending_focus
    );
}

fn assert_follow_grant_retired(engine: &WorldEngine, rev: u64, context: &str) {
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "{context}: the follow binding retired: {:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        engine
            .world
            .settlement
            .selection_scopes
            .values()
            .all(|scope| scope.rev != rev),
        "{context}: the follow scope retired"
    );
    assert!(
        engine
            .world
            .settlement
            .selection_targets
            .values()
            .all(|entry| entry.rev != rev),
        "{context}: the follow targets retired"
    );
    assert!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_none_or(|pending| {
                !(pending.cause == FocusRequestCause::ExplicitCommand
                    && (pending.cmd_seq == Some(2)
                        || pending
                            .after_shown
                            .as_ref()
                            .is_some_and(|after| after.op == "op-2")))
            }),
        "{context}: no correlated explicit pending focus survives: {:?}",
        engine.world.focus.pending_focus
    );
    assert!(
        engine
            .world
            .focus
            .pending_warp
            .as_ref()
            .is_none_or(|warp| warp.target != WindowId("win-a".to_owned())),
        "{context}: no pending warp to the mover survives: {:?}",
        engine.world.focus.pending_warp
    );
}

#[test]
fn host_send_follow_held_third_output_home_retires_follow_grant() {
    let (mut engine, home, target) = refused_before_call_rig();
    let rev = refused_before_call_binding_rev(&engine, "op-2");
    // Introduce out-b while the mover is still at the source, carrying
    // ambiguous called evidence for the follow write: settlement
    // latches the flight held through the production path, and the
    // grant stays live while the flight is merely held.
    let both_screens = || vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")];
    let both_natives = || {
        vec![
            host_native("out-a", &["na1", "na2"], "na1"),
            host_native("out-b", &["nb1", "nb2"], "nb1"),
        ]
    };
    let mut ambiguous = host_report(
        3,
        both_screens(),
        both_natives(),
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ],
        "peer-a",
        None,
    );
    ambiguous.member_attempts = vec![refused_before_call_ambiguous_attempt(&target)];
    host_accepted(&mut engine, &ambiguous);
    assert_held_flight(&engine, "ambiguous report");
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .any(|binding| binding.parent_op == "op-2"),
        "the follow binding survives the held latch: {:?}",
        engine.world.settlement.retained_selection
    );
    // ...then external input homes the held mover on the third
    // output: the held readable-home adoption drops the flight this
    // report while the target output still shows the departing view.
    let reply = host_accepted(
        &mut engine,
        &host_report(
            4,
            both_screens(),
            both_natives(),
            vec![
                host_fact("win-a", "out-b", 800, "nb1"),
                host_fact("peer-a", "out-a", 100, "na1"),
            ],
            "peer-a",
            None,
        ),
    );
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "the held flight adopted the external home and dropped: {:?}",
        reply.transfers
    );
    assert_eq!(
        host_home(&engine, "win-a").output,
        OutputId("out-b".to_owned()),
        "membership adopts the external third-output home"
    );
    assert_follow_grant_retired(&engine, rev, "held third-output home");
    // Retirement releases the withheld departing echo in the same
    // report: out-a's logical view reconciles back to the source even
    // though its physical native never left na1.
    assert_logical_view(
        &engine,
        "out-a",
        &home.workspace.0,
        "held third-output home",
    );
    // A later idle report (no command, no attempts) whose physical
    // current has switched to the other known binding then adopts
    // that different logical: retirement released the withholding, so
    // idle adoption is live rather than wedged on either view.
    host_accepted(
        &mut engine,
        &host_report(
            5,
            both_screens(),
            vec![
                host_native("out-a", &["na1", "na2"], "na2"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-b", 800, "nb1"),
                host_fact("peer-a", "out-a", 100, "na2"),
            ],
            "peer-a",
            None,
        ),
    );
    assert_logical_view(&engine, "out-a", &target, "idle echo after held adoption");
    assert_eq!(
        host_home(&engine, "win-a").output,
        OutputId("out-b".to_owned()),
        "idle echo keeps the adopted third-output home"
    );
}

#[test]
fn host_send_follow_held_recovery_source_retires_follow_grant() {
    let (mut engine, home, target) = refused_before_call_rig();
    let rev = refused_before_call_binding_rev(&engine, "op-2");
    // Ambiguous called evidence latches the flight held through the
    // production path; the grant stays live while held.
    let mut ambiguous = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2"], "na1")],
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ],
        "peer-a",
        None,
    );
    ambiguous.member_attempts = vec![refused_before_call_ambiguous_attempt(&target)];
    host_accepted(&mut engine, &ambiguous);
    assert_held_flight(&engine, "ambiguous report");
    // Incomplete report holds the flight across the gap...
    let mut gap = host_report(
        4,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2"], "na1")],
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ],
        "peer-a",
        None,
    );
    gap.inventory_complete = false;
    host_accepted(&mut engine, &gap);
    assert_held_flight(&engine, "incomplete gap");
    // ...then the recovery edge (complete again) with the mover back
    // at the readable source adopts-and-drops the held flight.
    let reply = host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("peer-a", "out-a", 100, "na1"),
            ],
            "peer-a",
            None,
        ),
    );
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "the held flight settled on the recovery edge: {:?}",
        reply.transfers
    );
    assert_eq!(host_home(&engine, "win-a"), home, "mover stays at source");
    assert_follow_grant_retired(&engine, rev, "held recovery source");
    // Retirement reconciles the departing view back to the source in
    // the same report. A later idle report (no command, no attempts)
    // whose physical current has switched to the other known binding
    // then adopts that different logical (and the mover's home with
    // it): idle adoption is live, not wedged on either view.
    assert_logical_view(&engine, "out-a", &home.workspace.0, "held recovery source");
    host_accepted(
        &mut engine,
        &host_report(
            6,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na2")],
            vec![
                host_fact("win-a", "out-a", 0, "na2"),
                host_fact("peer-a", "out-a", 100, "na2"),
            ],
            "peer-a",
            None,
        ),
    );
    assert_logical_view(&engine, "out-a", &target, "idle echo after held recovery");
    assert_eq!(
        host_home(&engine, "win-a"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(target.clone()),
        },
        "idle echo adopts the other binding's home"
    );
}

#[test]
fn host_send_follow_third_output_supersession_retires_follow_grant() {
    let (mut engine, home, target) = refused_before_call_rig();
    let rev = refused_before_call_binding_rev(&engine, "op-2");
    // Introduce out-b, then issue a newer unrelated selection there.
    let both_screens = || vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")];
    let both_natives = || {
        vec![
            host_native("out-a", &["na1", "na2"], "na1"),
            host_native("out-b", &["nb1", "nb2"], "nb1"),
        ]
    };
    let source_windows = || {
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ]
    };
    host_accepted(
        &mut engine,
        &host_report(
            3,
            both_screens(),
            both_natives(),
            source_windows(),
            "win-a",
            None,
        ),
    );
    let newer_workspace = engine
        .world
        .workspace
        .mapping
        .get("out-b")
        .and_then(|ring| ring.get(1))
        .expect("out-b second logical workspace")
        .clone();
    host_accepted(
        &mut engine,
        &host_report(
            4,
            both_screens(),
            both_natives(),
            source_windows(),
            "win-a",
            Some((
                4,
                WorldCommand::SelectWorkspace {
                    output: OutputId("out-b".to_owned()),
                    workspace: WorkspaceId(newer_workspace),
                },
            )),
        ),
    );
    let newer_rev = refused_before_call_binding_rev(&engine, "op-4");
    // External input lands the mover on the third output (neither the
    // source nor the target output): the unheld flight supersedes.
    let reply = host_accepted(
        &mut engine,
        &host_report(
            5,
            both_screens(),
            both_natives(),
            vec![
                host_fact("win-a", "out-b", 800, "nb1"),
                host_fact("peer-a", "out-a", 100, "na1"),
            ],
            "peer-a",
            None,
        ),
    );
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "third-output supersession dropped the flight: {:?}",
        reply.transfers
    );
    assert_eq!(
        host_home(&engine, "win-a").output,
        OutputId("out-b".to_owned()),
        "membership adopts the third-output home"
    );
    assert_follow_grant_retired(&engine, rev, "third-output supersession");
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .any(|binding| binding.parent_op == "op-4"),
        "the newer unrelated selection binding survives: {:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        engine
            .world
            .settlement
            .selection_scopes
            .values()
            .any(|scope| scope.rev == newer_rev),
        "the newer selection scope survives"
    );
    // Retirement releases the withheld departing echo in the same
    // report: out-a's logical view reconciles back to the source even
    // though its physical native never left na1.
    assert_logical_view(
        &engine,
        "out-a",
        &home.workspace.0,
        "third-output supersession",
    );
    // A later idle report (no command, no attempts) changing only
    // out-a's physical current to the other known binding then adopts
    // that different logical: retirement released the withholding, so
    // idle adoption is live rather than wedged on either view. The
    // mover stays on out-b, and the newer op-4 selection survives.
    host_accepted(
        &mut engine,
        &host_report(
            6,
            both_screens(),
            vec![
                host_native("out-a", &["na1", "na2"], "na2"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-b", 800, "nb1"),
                host_fact("peer-a", "out-a", 100, "na1"),
            ],
            "peer-a",
            None,
        ),
    );
    assert_logical_view(
        &engine,
        "out-a",
        &target,
        "idle echo after third-output supersession",
    );
    assert_eq!(
        host_home(&engine, "win-a").output,
        OutputId("out-b".to_owned()),
        "idle echo keeps the adopted third-output home"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .any(|binding| binding.parent_op == "op-4"),
        "the newer unrelated selection binding survives the idle echo: {:?}",
        engine.world.settlement.retained_selection
    );
}

#[test]
fn host_send_follow_close_retires_follow_grant() {
    let (mut engine, _home, _target) = refused_before_call_rig();
    let mut report = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2"], "na1")],
        vec![host_fact("peer-a", "out-a", 100, "na1")],
        "peer-a",
        None,
    );
    report.closed = vec![WindowId("win-a".to_owned())];
    let reply = host_accepted(&mut engine, &report);
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "explicit close dropped the flight: {:?}",
        reply.transfers
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the closed follow binding retired: {:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_none_or(|pending| { pending.window_id().is_none_or(|target| target.0 != "win-a") }),
        "no pending focus to the closed mover survives: {:?}",
        engine.world.focus.pending_focus
    );
    assert!(
        engine
            .world
            .focus
            .pending_warp
            .as_ref()
            .is_none_or(|warp| warp.target != WindowId("win-a".to_owned())),
        "no pending warp to the closed mover survives: {:?}",
        engine.world.focus.pending_warp
    );
}

#[test]
fn host_send_follow_arrival_settles_complete_control() {
    let (mut engine, _home, target) = refused_before_call_rig();
    let mut arrived = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2"], "na2")],
        vec![
            host_fact("win-a", "out-a", 0, "na2"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ],
        "win-a",
        None,
    );
    arrived.member_attempts = vec![MemberAttempt {
        operation_id: "op-2".to_owned(),
        window: WindowId("win-a".to_owned()),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: target.clone(),
        disposition: crate::world_report::MemberDisposition::Called(
            crate::world_report::FrameSetter::Accepted,
        ),
        pre: Some(refused_before_call_native_ref("out-a", "na1")),
        post: Some(refused_before_call_native_ref("out-a", "na2")),
        attempt_ms: 0,
    }];
    let reply = host_accepted(&mut engine, &arrived);
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "the arrived flight settled: {:?}",
        reply.transfers
    );
    assert_eq!(
        host_home(&engine, "win-a").workspace.0,
        target,
        "mover homed at the follow target"
    );
    assert!(
        reply
            .switch_settled
            .iter()
            .any(|event| event.operation_id == "op-2"
                && event.outcome == crate::world_report::SwitchOutcome::Complete),
        "arrival settles the follow selection complete: {:?}",
        reply.switch_settled
    );
}

#[test]
fn host_send_follow_directional_move_supersession_retires_follow_grant() {
    // A follow send (op-2, same-output) is outstanding when a
    // directional move to the right takes the mover across to out-b:
    // `retain_latest_window_transfer` drops the op-2 flight as a
    // predecessor and mints the directional flight, but the pair move
    // mints no selection binding, so nothing replaces the retained
    // selection on the old target (out-a). The superseded follow grant
    // must retire exactly like a settled refusal.
    let (mut engine, home, target) = refused_before_call_rig();
    let rev = refused_before_call_binding_rev(&engine, "op-2");
    let both_screens = || vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")];
    let both_natives = || {
        vec![
            host_native("out-a", &["na1", "na2"], "na1"),
            host_native("out-b", &["nb1", "nb2"], "nb1"),
        ]
    };
    let source_windows = || {
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("peer-a", "out-a", 100, "na1"),
        ]
    };
    host_accepted(
        &mut engine,
        &host_report(
            3,
            both_screens(),
            both_natives(),
            source_windows(),
            "win-a",
            None,
        ),
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .any(|binding| binding.parent_op == "op-2"),
        "control: introducing out-b alone keeps the follow grant live: {:?}",
        engine.world.settlement.retained_selection
    );
    let reply = host_accepted(
        &mut engine,
        &host_report(
            4,
            both_screens(),
            both_natives(),
            source_windows(),
            "win-a",
            Some((
                4,
                WorldCommand::MoveDirectional {
                    window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                    direction: crate::directional::Direction::Right,
                    same_axis: crate::directional::SameAxisMove::GroupWithNeighbor,
                },
            )),
        ),
    );
    assert!(
        reply.transfers.iter().any(|t| t.operation_id == "op-4"),
        "the directional move retained its cross-output flight: {:?}",
        reply.transfers
    );
    assert!(
        !reply.transfers.iter().any(|t| t.operation_id == "op-2"),
        "directional supersession dropped the follow flight: {:?}",
        reply.transfers
    );
    assert_follow_grant_retired(&engine, rev, "directional supersession");
    // Retirement matches the superseded op-2 / cmd_seq 2 exactly: the
    // directional move's newer explicit focus survives it.
    let pending = engine
        .world
        .focus
        .pending_focus
        .as_ref()
        .expect("the directional move minted a pending focus");
    assert_eq!(
        pending.cause,
        FocusRequestCause::ExplicitCommand,
        "the newer directional focus is explicit: {pending:?}"
    );
    assert_eq!(
        pending.cmd_seq,
        Some(4),
        "the newer directional focus survives supersession: {pending:?}"
    );
    assert_eq!(
        pending.target,
        crate::world_report::FocusTarget::Window(WindowId("win-a".to_owned())),
        "the newer directional focus targets the mover: {pending:?}"
    );
    // The old target's departing view reconciles back to the source in
    // the same report. A later idle report changing only out-a's
    // physical current then adopts that different native binding
    // (no selection binding mints or revives for op-2).
    assert_logical_view(
        &engine,
        "out-a",
        &home.workspace.0,
        "directional supersession",
    );
    host_accepted(
        &mut engine,
        &host_report(
            5,
            both_screens(),
            vec![
                host_native("out-a", &["na1", "na2"], "na2"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            source_windows(),
            "win-a",
            None,
        ),
    );
    assert_logical_view(
        &engine,
        "out-a",
        &target,
        "idle echo after directional move",
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "idle echo does not revive the superseded follow grant: {:?}",
        engine.world.settlement.retained_selection
    );
}

#[test]
fn host_send_follow_hotplug_return_keeps_follow_flight_and_grant() {
    // Attempted hotplug overwrite, return path: out-b disconnects onto
    // survivor out-a, a follow send then targets the displaced unit on
    // the surviving output, and out-b returns. The return's stray scan
    // must not replace the outstanding non-policy follow flight with a
    // policy pullback (the command path owns it), so the flight and its
    // grant survive untouched and no retirement is owed at the hotplug
    // retain site.
    let (mut engine, rig) = host_disconnect_rig();
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "",
            None,
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "removed origin displaced"
    );
    assert_eq!(
        host_hp_for(&gone, "win-b").len(),
        1,
        "displacement policy pending: {:?}",
        gone.transfers
    );
    // Truthful survivor evidence drops the pending policy flight.
    host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "",
            None,
        ),
    );
    assert!(
        !engine
            .world
            .settlement
            .retained
            .iter()
            .any(|t| matches!(&t.target.kind, TransferKind::Window(w) if w.0 == "win-b")),
        "policy superseded before the follow send: {:?}",
        engine.world.settlement.retained
    );
    // Follow-send win-b onto the displaced unit hosted by the survivor.
    let sent = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            Some((
                4,
                WorldCommand::Send {
                    window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                    target_output: OutputId("out-a".to_owned()),
                    target_workspace: crate::directional::WorkspaceId(rig.b1.clone()),
                    follow: true,
                },
            )),
        ),
    );
    assert!(
        sent.transfers.iter().any(|t| t.operation_id == "op-4"),
        "follow send retained: {:?}",
        sent.transfers
    );
    let rev = refused_before_call_binding_rev(&engine, "op-4");
    // The panel returns under a renamed handle while the follow is
    // still outstanding (no arrival evidence is ever supplied).
    let back = host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-c", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "",
            None,
        ),
    );
    assert!(
        !engine.world.workspace.displaced.contains_key("out-b"),
        "same panel under a new handle reclaims: {:?}",
        engine.world.workspace.displaced
    );
    assert!(
        host_hp_for(&back, "win-b").is_empty(),
        "no hotplug pullback replaces the follow flight: {:?}",
        back.transfers
    );
    assert!(
        back.transfers.iter().any(|t| t.operation_id == "op-4"),
        "the follow flight survives the return: {:?}",
        back.transfers
    );
    assert_eq!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .find(|binding| binding.parent_op == "op-4")
            .map(|binding| binding.rev),
        Some(rev),
        "the follow grant survives the return untouched: {:?}",
        engine.world.settlement.retained_selection
    );
    assert_eq!(
        host_home(&engine, "win-b").workspace.0,
        rig.b1,
        "mover keeps the followed displaced unit"
    );
}
