#[test]
fn planner_name_request_disallows_queueing() {
    let flags = zbus::fdo::RequestNameFlags::DoNotQueue as u32;
    assert_eq!(flags, 0x04);
    assert_eq!(flags & (0x01 | 0x02), 0);
}

#[test]
fn owner_monitor_uses_fixed_dbus_contract() {
    let rule = crate::serving_auth::owner_changes_match_rule()
        .unwrap()
        .to_string();
    assert!(rule.contains("type='signal'"), "{rule}");
    assert!(rule.contains("sender='org.freedesktop.DBus'"), "{rule}");
    assert!(rule.contains("interface='org.freedesktop.DBus'"), "{rule}");
    assert!(rule.contains("member='NameOwnerChanged'"), "{rule}");
}

#[test]
fn planner_name_loss_is_terminal() {
    assert!(planner_name_lost(SERVICE, None, Some(":1.7")));
    assert!(planner_name_lost(SERVICE, Some(":1.9"), Some(":1.7")));
    assert!(!planner_name_lost(SERVICE, Some(":1.7"), Some(":1.7")));
    assert!(!planner_name_lost(kwin_service(), None, Some(":1.7")));
}

#[test]
fn planner_name_change_handler_exits_on_loss() {
    let mut registered = Some(":1.7".to_owned());
    let result = handle_name_owner_changed(&mut registered, SERVICE, None, Some(":1.7"), true);
    assert!(result.is_err());
    assert_eq!(registered, None);

    // A pre-acquisition transition, for example a previous owner exiting
    // while startup is still publishing, is not a terminal loss.
    let mut registered = Some(":1.7".to_owned());
    let result = handle_name_owner_changed(&mut registered, SERVICE, None, Some(":1.7"), false);
    assert!(result.is_ok());
    assert_eq!(registered, None);

    let mut registered = Some(":1.7".to_owned());
    let result =
        handle_name_owner_changed(&mut registered, kwin_service(), None, Some(":1.7"), true);
    assert!(result.is_ok());
    assert_eq!(registered, Some(":1.7".to_owned()));
}

#[test]
fn connection_loss_and_monitor_end_are_errors() {
    let serving = serving_connection_lost_error();
    assert!(serving.to_string().contains("serving connection was lost"));
    let ended = owner_monitor_ended_error();
    assert!(ended.to_string().contains("monitor ended unexpectedly"));
}

fn malformed_owner_message() -> zbus::message::Message {
    use crate::world_service::WORLD_METHOD;
    zbus::message::Message::method_call(OBJECT, WORLD_METHOD)
        .unwrap()
        .destination(SERVICE)
        .unwrap()
        .interface(INTERFACE)
        .unwrap()
        .build(&("arg",))
        .unwrap()
}

fn owner_signal_message(name: &str, old_owner: &str, new_owner: &str) -> zbus::message::Message {
    zbus::message::Message::signal(
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameOwnerChanged",
    )
    .unwrap()
    .sender("org.freedesktop.DBus")
    .unwrap()
    .build(&(name, old_owner, new_owner))
    .unwrap()
}

fn invalid_owner_args_message() -> zbus::message::Message {
    zbus::message::Message::signal(
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "NameOwnerChanged",
    )
    .unwrap()
    .sender("org.freedesktop.DBus")
    .unwrap()
    .build(&("only-one-field",))
    .unwrap()
}

#[test]
fn malformed_owner_signal_skips_and_later_valid_signal_applies() {
    let our = ":1.7";
    let mut registered = Some(our.to_owned());
    let mut acquired = false;
    let decision = decide_owner_signal(
        malformed_owner_message(),
        &mut registered,
        Some(our),
        &mut acquired,
    )
    .expect("malformed signal never fails");
    assert_eq!(decision, OwnerSignalDecision::SkippedMalformed);
    assert_eq!(registered, Some(our.to_owned()), "skip preserves owner pin");

    let decision = decide_owner_signal(
        owner_signal_message(kwin_service(), "", ":1.9"),
        &mut registered,
        Some(our),
        &mut acquired,
    )
    .expect("unrelated valid signal never fails");
    assert_eq!(decision, OwnerSignalDecision::Handled);
    assert_eq!(
        registered,
        Some(our.to_owned()),
        "unrelated signal keeps pin"
    );
    assert!(!acquired, "unrelated name never activates the planner name");
}

#[test]
fn invalid_owner_args_skip_and_later_valid_signal_applies() {
    let our = ":1.7";
    let mut registered = Some(our.to_owned());
    let mut acquired = false;
    let decision = decide_owner_signal(
        invalid_owner_args_message(),
        &mut registered,
        Some(our),
        &mut acquired,
    )
    .expect("invalid args never fail");
    assert_eq!(decision, OwnerSignalDecision::SkippedInvalidArgs);
    assert_eq!(registered, Some(our.to_owned()), "skip preserves owner pin");

    // A planner-name transition before our own acquisition, such as a
    // previous instance exiting while startup is still running, is not a
    // terminal loss.
    let pre_acquisition = decide_owner_signal(
        owner_signal_message(SERVICE, our, ""),
        &mut registered,
        Some(our),
        &mut acquired,
    );
    assert!(
        pre_acquisition.is_ok(),
        "pre-acquisition planner transitions must not terminate startup"
    );
    assert!(!acquired);
    assert_eq!(registered, None);

    let decision = decide_owner_signal(
        owner_signal_message(SERVICE, our, our),
        &mut registered,
        Some(our),
        &mut acquired,
    )
    .expect("later valid signal never fails");
    assert_eq!(decision, OwnerSignalDecision::Handled);
    assert_eq!(registered, Some(our.to_owned()));
    assert!(acquired, "first own-owner signal confirms acquisition");

    let loss = decide_owner_signal(
        owner_signal_message(SERVICE, our, ""),
        &mut registered,
        Some(our),
        &mut acquired,
    );
    assert!(loss.is_err(), "real name loss stays terminal");
    assert_eq!(registered, None);
}

fn wait_until_retired_sender(world: &WorldService, sender: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !world.has_retired_sender(sender) {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for retired sender {sender}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn wait_until_alias_loss(world: &WorldService, alias: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while !world.has_observed_alias_loss(alias) {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for alias loss {alias}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn private_bus_issuer_loss_retires_namespace_preserves_fifo_and_closes_auth_race() {
    use crate::world_broker::{MAX_COMMAND_CLIENTS, MAX_SETTLED_RESULTS};
    use crate::world_service::{QUEUE_METHOD, TAKE_METHOD, WORLD_METHOD};

    let bus = PrivateBus::start();
    let endpoint = PlannerEndpoint::without_intent_store();
    let world = endpoint.world.clone();
    let auth_gate_slot = endpoint.queue_auth_gate.clone();
    let auth_calls_counter = endpoint.queue_auth_calls.clone();
    let (server, monitor_thread) = serve_world_with_owner_monitor(&bus, endpoint);

    let actuator = bus.session();
    actuator
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let actuator_proxy = intent_proxy(&actuator);
    let hs_req = handshake_request("b5-adapter", "hs-1")
        .replacen("\"maximize\":false", "\"maximize\":true", 1)
        .replacen("\"fullscreen\":false", "\"fullscreen\":true", 1)
        .replacen("\"nativeSticky\":false", "\"nativeSticky\":true", 1);
    let discovery: serde_json::Value = serde_json::from_str(&call_intent(
        &actuator_proxy,
        crate::world_service::DISCOVERY_METHOD,
        &hs_req,
    ))
    .expect("discovery JSON");
    let generation = discovery["gen"].as_str().expect("gen").to_owned();
    let settings: serde_json::Value = serde_json::from_str(&call_intent(
        &actuator_proxy,
        crate::world_service::DISCOVERY_METHOD,
        &settings_request("b5-adapter", &generation, "settings-1"),
    ))
    .expect("settings JSON");
    assert_eq!(settings["status"], "accepted");
    let mut capture_seq = 1_u64;

    let queue_op = |proxy: &zbus::blocking::Proxy<'_>, client: &str, cmd_id: u64, op_json: &str| {
        let req = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"{client}\",\"clientCmd\":\"{cmd_id}\",\
                    \"command\":{op_json}}}"
        );
        serde_json::from_str::<serde_json::Value>(&call_intent(proxy, QUEUE_METHOD, &req))
            .expect("queue JSON")
    };
    let queue_cmd = |proxy: &zbus::blocking::Proxy<'_>, client: &str, cmd_id: u64| {
        queue_op(
            proxy,
            client,
            cmd_id,
            "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
        )
    };
    let take_cmd = |proxy: &zbus::blocking::Proxy<'_>, client: &str, cmd_id: u64| {
        let req = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"{client}\",\"clientCmd\":\"{cmd_id}\"}}"
        );
        serde_json::from_str::<serde_json::Value>(&call_intent(proxy, TAKE_METHOD, &req))
            .expect("take JSON")
    };
    let drain_capture = |seq: &mut u64| {
        let env = capture_envelope("b5-adapter", &generation, &format!("src-{seq}"), *seq);
        *seq += 1;
        let rep: serde_json::Value =
            serde_json::from_str(&call_intent(&actuator_proxy, WORLD_METHOD, &env))
                .expect("capture JSON");
        assert_eq!(rep["ready"], true, "{rep}");
    };

    // 1. Live dedup after result eviction: live sender settles > MAX_SETTLED_RESULTS
    //    commands so cmd_id=1 evicts from settled, yet Queue and Take still dedup.
    let s_live = bus.session();
    let s_live_proxy = intent_proxy(&s_live);
    assert_eq!(queue_cmd(&s_live_proxy, "live-c", 1)["outcome"], "queued");
    drain_capture(&mut capture_seq);
    for batch_start in (2..=(MAX_SETTLED_RESULTS as u64 + 10)).step_by(100) {
        let batch_end = (batch_start + 99).min(MAX_SETTLED_RESULTS as u64 + 10);
        for id in batch_start..=batch_end {
            assert_eq!(queue_cmd(&s_live_proxy, "live-c", id)["outcome"], "queued");
        }
        drain_capture(&mut capture_seq);
    }
    assert_eq!(
        queue_cmd(&s_live_proxy, "live-c", 1)["outcome"],
        "duplicate"
    );
    assert_eq!(take_cmd(&s_live_proxy, "live-c", 1)["outcome"], "duplicate");

    // 2. Well-known alias loss does NOT retire unique-name namespace;
    //    synchronize with monitor delivery before asserting.
    let alias = "org.omnitiler.TestAlias";
    s_live.request_name(alias).expect("acquire alias");
    s_live.release_name(alias).expect("release alias");
    wait_until_alias_loss(&world, alias);
    assert_eq!(
        queue_cmd(&s_live_proxy, "live-c", 1)["outcome"],
        "duplicate"
    );

    // 3. Loss frees bounded namespace space (MAX_COMMAND_CLIENTS).
    let s_filler = bus.session();
    let s_filler_unique = s_filler.unique_name().expect("filler unique").to_string();
    let s_filler_proxy = intent_proxy(&s_filler);
    for idx in 0..(MAX_COMMAND_CLIENTS - 1) {
        let client = format!("fill-{idx}");
        assert_eq!(queue_cmd(&s_filler_proxy, &client, 1)["outcome"], "queued");
        if idx % 100 == 99 {
            drain_capture(&mut capture_seq);
        }
    }
    drain_capture(&mut capture_seq);

    let s_other = bus.session();
    let s_other_proxy = intent_proxy(&s_other);
    let full_rep = queue_cmd(&s_other_proxy, "other-c", 1);
    assert_eq!(full_rep["kind"], "queue-full", "{full_rep}");

    drop(s_filler_proxy);
    s_filler.close().expect("close s_filler");
    wait_until_retired_sender(&world, &s_filler_unique);
    assert_eq!(queue_cmd(&s_other_proxy, "other-c", 1)["outcome"], "queued");
    drain_capture(&mut capture_seq);
    assert_eq!(take_cmd(&s_other_proxy, "other-c", 1)["outcome"], "ready");

    // 4. Loss removes existing settled/retired victim results, preserves
    //    already-filed noncommuting FIFO work (focus win-b, then
    //    toggle-maximize currentFocus) with checked actuator state oracle,
    //    suppresses post-loss orphan result, leaves other live sender with
    //    same (client, cmd) unaffected, and prevents new unique sender from
    //    inheriting/replaying retired scope.
    let seed_two_env = two_window_capture_envelope(
        "b5-adapter",
        &generation,
        &format!("src-{capture_seq}"),
        capture_seq,
        "win-a",
    );
    capture_seq += 1;
    let seed_two: serde_json::Value =
        serde_json::from_str(&call_intent(&actuator_proxy, WORLD_METHOD, &seed_two_env))
            .expect("seed two windows");
    assert_eq!(seed_two["ready"], true, "{seed_two}");

    let s_victim = bus.session();
    let s_victim_unique = s_victim.unique_name().expect("victim unique").to_string();
    let s_victim_proxy = intent_proxy(&s_victim);
    assert_eq!(
        queue_cmd(&s_victim_proxy, "victim-hist", 1)["outcome"],
        "queued"
    );
    assert_eq!(
        queue_cmd(&s_victim_proxy, "victim-hist", 2)["outcome"],
        "queued"
    );
    let hist_env = two_window_capture_envelope(
        "b5-adapter",
        &generation,
        &format!("src-{capture_seq}"),
        capture_seq,
        "win-a",
    );
    capture_seq += 1;
    let hist_rep: serde_json::Value =
        serde_json::from_str(&call_intent(&actuator_proxy, WORLD_METHOD, &hist_env))
            .expect("hist capture JSON");
    assert_eq!(hist_rep["ready"], true, "{hist_rep}");
    assert_eq!(
        take_cmd(&s_victim_proxy, "victim-hist", 1)["outcome"],
        "ready"
    );
    assert_eq!(
        world.settled_and_retired_counts_for_sender(&s_victim_unique),
        (1, 1),
        "victim must have 1 settled and 1 retired result before loss"
    );

    assert_eq!(
        queue_op(
            &s_victim_proxy,
            "shared-client",
            1,
            "{\"op\":\"focus\",\"win\":\"win-b\"}",
        )["outcome"],
        "queued"
    );
    assert_eq!(
        queue_op(
            &s_other_proxy,
            "shared-client",
            1,
            "{\"op\":\"toggle-maximize\",\"win\":{\"currentFocus\":true}}",
        )["outcome"],
        "queued"
    );

    drop(s_victim_proxy);
    s_victim.close().expect("close s_victim");
    wait_until_retired_sender(&world, &s_victim_unique);
    assert_eq!(
        world.settled_and_retired_counts_for_sender(&s_victim_unique),
        (0, 0),
        "settled and retired victim results must be removed on loss"
    );

    let fifo_env = two_window_capture_envelope(
        "b5-adapter",
        &generation,
        &format!("src-{capture_seq}"),
        capture_seq,
        "win-a",
    );
    capture_seq += 1;
    let fifo_rep: serde_json::Value =
        serde_json::from_str(&call_intent(&actuator_proxy, WORLD_METHOD, &fifo_env))
            .expect("fifo capture JSON");
    assert_eq!(fifo_rep["ready"], true, "{fifo_rep}");
    assert_eq!(fifo_rep["focusRequest"]["target"], "win-b", "{fifo_rep}");
    let windows = fifo_rep["windows"].as_array().expect("windows array");
    let win_a = windows.iter().find(|w| w["win"] == "win-a").expect("win-a");
    let win_b = windows.iter().find(|w| w["win"] == "win-b").expect("win-b");
    assert_eq!(
        win_a["state"],
        serde_json::json!([]),
        "win-a must remain unmaximized: {win_a}"
    );
    assert_eq!(
        win_b["state"][0]["property"], "maximized",
        "focus win-b then toggle-maximize currentFocus must maximize win-b: {win_b}"
    );
    assert_eq!(
        win_b["state"][0]["value"], true,
        "focus win-b then toggle-maximize currentFocus must maximize win-b: {win_b}"
    );
    assert_eq!(
        world.settled_and_retired_counts_for_sender(&s_victim_unique),
        (0, 0),
        "post-loss orphan result must be suppressed"
    );
    let other_take = take_cmd(&s_other_proxy, "shared-client", 1);
    assert_eq!(other_take["outcome"], "ready", "{other_take}");
    assert_eq!(other_take["result"]["win"], "win-b", "{other_take}");

    let s_fresh = bus.session();
    let s_fresh_proxy = intent_proxy(&s_fresh);
    assert_eq!(
        take_cmd(&s_fresh_proxy, "shared-client", 1)["kind"],
        "unknown-command"
    );
    assert_eq!(
        queue_cmd(&s_fresh_proxy, "shared-client", 1)["outcome"],
        "queued"
    );
    drain_capture(&mut capture_seq);
    assert_eq!(
        take_cmd(&s_fresh_proxy, "shared-client", 1)["outcome"],
        "ready"
    );

    // 5. Positive-auth barrier: unrelated unique-sender loss does NOT
    //    reauthorize or refuse a live caller, while exact-sender loss
    //    invalidates only that sender's in-flight commit.
    let s_unrelated = bus.session();
    let s_unrelated_unique = s_unrelated
        .unique_name()
        .expect("unrelated unique")
        .to_string();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let release_lock = Arc::new(async_lock::Mutex::new(()));
    let held_release = release_lock.lock_blocking();
    auth_calls_counter.store(0, std::sync::atomic::Ordering::SeqCst);
    *auth_gate_slot
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(Arc::new(super::TestQueueAuthGate {
        entered_tx,
        release_lock: release_lock.clone(),
        result_tx: None,
    }));

    let s_other_for_thread = s_other.clone();
    let live_barrier_req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"other-c\",\"clientCmd\":\"2\",\
            \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    let live_thread = std::thread::spawn(move || {
        let p = intent_proxy(&s_other_for_thread);
        serde_json::from_str::<serde_json::Value>(&call_intent(&p, QUEUE_METHOD, &live_barrier_req))
            .expect("live barrier JSON")
    });
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("live QueueWorldCommand reached post-auth barrier");
    s_unrelated.close().expect("close s_unrelated connection");
    wait_until_retired_sender(&world, &s_unrelated_unique);
    drop(held_release);
    let live_rep = live_thread.join().expect("join live barrier thread");
    assert_eq!(live_rep["outcome"], "queued", "{live_rep}");
    assert_eq!(
        auth_calls_counter.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "unrelated peer loss must not cause reauthorization"
    );
    drain_capture(&mut capture_seq);
    assert_eq!(take_cmd(&s_other_proxy, "other-c", 2)["outcome"], "ready");

    // Exact-sender loss at the positive-auth barrier refuses unauthorized
    // without recreating the retired scope.
    let s_race = bus.session();
    let s_race_unique = s_race.unique_name().expect("race unique").to_string();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    let release_lock = Arc::new(async_lock::Mutex::new(()));
    let held_release = release_lock.lock_blocking();
    *auth_gate_slot
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(Arc::new(super::TestQueueAuthGate {
        entered_tx,
        release_lock: release_lock.clone(),
        result_tx: Some(result_tx),
    }));

    let s_race_for_thread = s_race.clone();
    let race_req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"race-client\",\"clientCmd\":\"1\",\
            \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    let race_thread = std::thread::spawn(move || {
        let p = intent_proxy(&s_race_for_thread);
        let _ = p.call_method(QUEUE_METHOD, &(&race_req,));
    });
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(3))
        .expect("QueueWorldCommand reached post-auth barrier");
    s_race.close().expect("close s_race connection");
    wait_until_retired_sender(&world, &s_race_unique);
    drop(held_release);
    let race_reply: serde_json::Value = serde_json::from_str(
        &result_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("handler must complete and report exact-sender refusal"),
    )
    .expect("race reply JSON");
    assert_eq!(race_reply["outcome"], "rejected", "{race_reply}");
    assert_eq!(race_reply["kind"], "unauthorized", "{race_reply}");
    race_thread.join().expect("join race thread");
    assert!(
        !world.has_highwater_for_sender(&s_race_unique),
        "post-loss QueueWorldCommand must not recreate highwater namespace"
    );
    drain_capture(&mut capture_seq);
    assert_eq!(
        world.settled_and_retired_counts_for_sender(&s_race_unique),
        (0, 0),
        "post-loss QueueWorldCommand must not recreate retired scope"
    );

    drop(s_live_proxy);
    drop(s_live);
    drop(s_other_proxy);
    drop(s_other);
    drop(s_fresh_proxy);
    drop(s_fresh);
    drop(actuator_proxy);
    drop(actuator);
    server.close().expect("close server connection");
    drop(bus);
    monitor_thread
        .join()
        .expect("owned monitor thread must exit cleanly");
}

#[test]
fn armed_namespace_prefers_observed_owner_over_later_baseline_reply() {
    let bus = PrivateBus::start();
    let caller = bus.session();
    let caller_unique = caller
        .unique_name()
        .expect("caller connection has a unique name")
        .to_string();
    let connection = bus.session();
    let (auth, _messages) =
        crate::serving_auth::arm(&connection, kwin_service()).expect("arm observer");
    assert!(
        auth.baseline_unknown(),
        "arming no longer blocks for the baseline; recovery must not mask signals"
    );

    // Real receive positions capture the reviewed sequence: the owner
    // change is received at `signal_position` and the request arrives
    // later at `target`, while the initial arm baseline is unknown.
    let read_position = |()| {
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .expect("daemon reply carries a receive position")
            .recv_position()
    };
    let signal_position = read_position(());
    let target = read_position(());
    assert!(
        target > signal_position,
        "the request must be received after the owner change"
    );
    auth.note_selected_owner_change(signal_position, Some(&caller_unique));

    let namespace = async_io::block_on(resolve_armed_namespace(&auth, connection.inner(), target))
        .expect("an observed owner must authorize without a live lookup");
    assert!(
        namespace.authorizes_sender(&caller_unique),
        "the owner observed before the request must authorize it"
    );
    assert!(
        auth.baseline_unknown(),
        "a live GetNameOwner reply would land after the request and must not run when \
             the observed owner already covers it"
    );
}

#[test]
fn startup_drains_signal_flood_and_keeps_trusted_owner_change() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    let bus = PrivateBus::start();
    let original_owner = bus.session();
    original_owner
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let server = bus.session();
    let endpoint = PlannerEndpoint::without_intent_store();

    let (gate_reached, gate_wait) = mpsc::channel();
    let (gate_release, gate_resume) = mpsc::channel();
    let drainer_exited = Arc::new(AtomicBool::new(false));
    let publish_connection = server.clone();
    let publish_exited = Arc::clone(&drainer_exited);
    let (published, publish_result) = mpsc::channel();
    let publisher = std::thread::spawn(move || {
        let result = publish_serving_endpoint_inner(
            &publish_connection,
            endpoint,
            Some(Box::new(move || {
                gate_reached.send(()).expect("signal startup gate");
                gate_resume.recv().expect("wait for the signal flood");
            })),
            Some(publish_exited),
        );
        let _ = published.send(result);
    });

    gate_wait
        .recv_timeout(Duration::from_secs(10))
        .expect("startup must reach the drain gate");
    // Each live connection emits its own unrelated NameOwnerChanged at
    // Hello. More than the 64-slot unfiltered queue, held while startup is
    // paused between blocking daemon calls, would block the socket reader
    // if the single drainer were not already consuming the same stream.
    let burst: Vec<Connection> = (0..96).map(|_| bus.session()).collect();

    // Replace the trusted owner after the startup baseline was captured
    // but before publication. The ordered stream must retain these
    // signals, not just the later baseline.
    original_owner
        .release_name(kwin_service())
        .expect("release KWin name");
    let new_owner = bus.session();
    new_owner
        .request_name(kwin_service())
        .expect("new owner claims KWin name");
    let new_owner_unique = new_owner
        .unique_name()
        .expect("new owner has a unique name")
        .to_string();

    gate_release.send(()).expect("release startup gate");
    let (auth, observer) = publish_result
        .recv_timeout(Duration::from_secs(20))
        .expect("startup must complete while the bounded stream is flooded")
        .expect("startup must succeed");
    publisher.join().expect("publisher thread must exit");

    let probe_position = server
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetId",
            &(),
        )
        .expect("read a post-publication position")
        .recv_position();
    assert!(
        async_io::block_on(auth.wait_for_processed(probe_position)),
        "the drainer must process every message before the probe position"
    );
    assert_eq!(
        auth.owner_at(probe_position),
        Some(Some(new_owner_unique)),
        "the trusted-owner change received during startup must not be lost"
    );
    assert!(
        auth.planner_name_acquired_for(probe_position),
        "the ordered stream must confirm activation at or before the probe"
    );

    server.close().expect("close serving connection");
    observer.join().expect("the single drainer must exit");
    assert!(
        drainer_exited.load(Ordering::SeqCst),
        "the startup drainer must be joined, not leaked"
    );
    drop(burst);
    drop(new_owner);
    drop(original_owner);
}

#[test]
fn startup_failure_joins_the_single_drainer() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let bus = PrivateBus::start();
    let existing = bus.session();
    existing
        .request_name(SERVICE)
        .expect("another planner owns the service name");
    let server = bus.session();
    let drainer_exited = Arc::new(AtomicBool::new(false));

    let result = publish_serving_endpoint_inner(
        &server,
        PlannerEndpoint::without_intent_store(),
        None,
        Some(Arc::clone(&drainer_exited)),
    );
    result
        .err()
        .expect("DoNotQueue acquisition against a live owner must fail");
    assert!(
        drainer_exited.load(Ordering::SeqCst),
        "a failed startup must join the drainer instead of leaking its thread"
    );
    assert!(
        server.is_closed(),
        "a failed startup must close the serving connection so no iterator or match leaks"
    );
    drop(existing);
}

/// Startup cleanup closes the terminal barrier first and then the serving
/// connection. When the drainer wakes on the stream's own end instead of a
/// queued transport error, that coordinated close must remain silent:
/// `receive-ended` is reserved for an ordered monitor that ended without an
/// owner-initiated shutdown.
#[test]
fn startup_closed_barrier_eof_does_not_log_receive_ended() {
    let bus = PrivateBus::start();
    let root = fresh_intent_root().expect("create an isolated broker log directory");
    let session = BrokerSession::start_test(Level::Info, &root, false);
    let log = session.log();
    let endpoint = PlannerEndpoint::without_intent_store().with_log(log.clone());
    let server = bus.session();
    let our_unique = server
        .unique_name()
        .expect("serving connection has a unique name")
        .to_string();
    let (auth, messages) =
        crate::serving_auth::arm(&server, kwin_service()).expect("arm serving stream");

    // Mirror `ServingObserver::shutdown`'s order: close the terminal
    // barrier, close the serving connection, then join. Exhausting the
    // iterator first removes the transport race and hands the drainer the
    // closed-barrier EOF edge directly; that path previously exited the
    // loop without the `auth.is_closed()` check and logged `receive-ended`.
    auth.close();
    let closed = server.clone();
    server.close().expect("close the serving connection");
    let mut messages = messages;
    messages.by_ref().for_each(drop);

    let _ = run_serving_receive_loop(
        &closed,
        messages,
        &endpoint.world,
        &auth,
        Some(endpoint.capture_pause.as_ref()),
        Some(&our_unique),
        &log,
    );

    // `serve` records the failed publication after joining the drainer;
    // emitting the same record proves this isolated writer is live, so the
    // negative assertion below cannot pass vacuously.
    log.broker_fault(BrokerFault::PublicationFailed);
    session.finish();

    let text = std::fs::read_to_string(root.join("broker.log"));
    let _ = std::fs::remove_dir_all(root);
    let text = text.expect("read the flushed broker log");
    assert!(
        text.contains(" | ERROR | broker | broker-fault | reason=publication-failed"),
        "the isolated broker log must capture the startup failure: {text}"
    );
    assert!(
        !text.contains("reason=receive-ended"),
        "a coordinated startup shutdown must not log receive-ended: {text}"
    );
}

#[test]
fn private_bus_auth_cache_typed_queries_stop_after_warmup() {
    use crate::test_private_bus::BusMonitor;
    let bus = PrivateBus::start();
    let owner = bus.session();
    owner
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let owner_unique = owner
        .unique_name()
        .expect("owner connection has a unique name")
        .to_string();
    let monitor = BusMonitor::start(&bus);
    let (server, auth, receive_thread) =
        serve_world_armed(&bus, PlannerEndpoint::without_intent_store());
    let owner_proxy = intent_proxy(&owner);

    // Publication arms the immutable identity once; nothing per request.
    let published = monitor.segment(&server, 1);
    assert_eq!(daemon_call_count(&published, "GetId"), 1, "{published:?}");
    assert_eq!(
        daemon_call_count(&published, "GetNameOwner"),
        1,
        "{published:?}"
    );
    assert_eq!(
        daemon_call_count(&published, "GetConnectionUnixUser"),
        0,
        "{published:?}"
    );

    // First authorized request warms the caller UID cache.
    discovery_accepted(&owner_proxy, "auth-cache", 0);
    let warmup = monitor.segment(&server, 2);
    assert_eq!(
        daemon_call_count(&warmup, "GetConnectionUnixUser"),
        1,
        "{warmup:?}"
    );
    assert_eq!(daemon_call_count(&warmup, "GetId"), 0, "{warmup:?}");
    assert_eq!(daemon_call_count(&warmup, "GetNameOwner"), 0, "{warmup:?}");
    assert_eq!(
        auth.cached_uid(&owner_unique),
        Some(rustix::process::geteuid().as_raw()),
        "the warmup request must have populated the caller cache"
    );

    const STEADY_CALLS: u64 = 8;
    for sequence in 1..=STEADY_CALLS {
        discovery_accepted(&owner_proxy, "auth-cache", sequence);
    }
    let steady = monitor.segment(&server, 3);
    assert_no_auth_queries(&steady, "steady state");

    drop(owner_proxy);
    drop(owner);
    server.close().expect("close serving connection");
    receive_thread
        .join()
        .expect("owned serving receive thread must exit cleanly");
    drop(monitor);
    drop(bus);
}

#[test]
fn private_bus_auth_cache_owner_transfer_and_loss_decisions() {
    use crate::test_private_bus::BusMonitor;
    let bus = PrivateBus::start();
    let owner_a = bus.session();
    owner_a
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let monitor = BusMonitor::start(&bus);
    let (server, _auth, receive_thread) =
        serve_world_armed(&bus, PlannerEndpoint::without_intent_store());
    let owner_b = bus.session();
    let proxy_a = intent_proxy(&owner_a);
    let proxy_b = intent_proxy(&owner_b);

    let published = monitor.segment(&server, 1);
    assert_eq!(daemon_call_count(&published, "GetId"), 1, "{published:?}");
    assert_eq!(
        daemon_call_count(&published, "GetNameOwner"),
        1,
        "{published:?}"
    );
    assert_eq!(
        daemon_call_count(&published, "GetConnectionUnixUser"),
        0,
        "{published:?}"
    );

    discovery_accepted(&proxy_a, "auth-cache", 0);
    // The future owner is same-UID but not the selected compositor yet.
    discovery_rejected(&proxy_b, "auth-cache", 1, "not-compositor-owner");
    let warmup = monitor.segment(&server, 2);
    assert_eq!(
        daemon_call_count(&warmup, "GetConnectionUnixUser"),
        2,
        "{warmup:?}"
    );
    assert_eq!(daemon_call_count(&warmup, "GetId"), 0, "{warmup:?}");
    assert_eq!(daemon_call_count(&warmup, "GetNameOwner"), 0, "{warmup:?}");

    // Loss without a successor is observed before the caller's request.
    owner_a
        .release_name(kwin_service())
        .expect("release KWin name");
    discovery_rejected(&proxy_a, "auth-cache", 2, "namespace-unavailable");
    // The superseded owner stays rejected immediately after transfer.
    owner_b
        .request_name(kwin_service())
        .expect("new owner claims KWin name");
    discovery_rejected(&proxy_a, "auth-cache", 3, "not-compositor-owner");
    // The new owner authorizes only after its claim became visible.
    discovery_accepted(&proxy_b, "auth-cache", 4);
    // Final loss with no successor keeps every caller unauthorized.
    owner_b
        .release_name(kwin_service())
        .expect("release KWin name");
    discovery_rejected(&proxy_b, "auth-cache", 5, "namespace-unavailable");
    discovery_rejected(&proxy_a, "auth-cache", 6, "namespace-unavailable");

    let transferred = monitor.segment(&server, 3);
    assert_no_auth_queries(&transferred, "owner transfer and loss");

    drop(proxy_a);
    drop(proxy_b);
    drop(owner_a);
    drop(owner_b);
    server.close().expect("close serving connection");
    receive_thread
        .join()
        .expect("owned serving receive thread must exit cleanly");
    drop(monitor);
    drop(bus);
}

#[test]
fn private_bus_auth_cache_caller_disconnect_evicts_uid() {
    let bus = PrivateBus::start();
    let caller = bus.session();
    caller
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let caller_unique = caller
        .unique_name()
        .expect("caller connection has a unique name")
        .to_string();
    let (server, auth, receive_thread) =
        serve_world_armed(&bus, PlannerEndpoint::without_intent_store());
    {
        let caller_proxy = intent_proxy(&caller);
        discovery_accepted(&caller_proxy, "auth-cache", 0);
    }
    let expected_uid = rustix::process::geteuid().as_raw();
    assert_eq!(
        auth.cached_uid(&caller_unique),
        Some(expected_uid),
        "the authorized request must have cached the caller UID"
    );

    drop(caller);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while auth.cached_uid(&caller_unique).is_some() {
        assert!(
            std::time::Instant::now() < deadline,
            "caller disconnect must evict the cached UID"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        auth.cached_uid(&caller_unique),
        None,
        "the evicted caller UID must stay removed"
    );

    server.close().expect("close serving connection");
    receive_thread
        .join()
        .expect("owned serving receive thread must exit cleanly");
    drop(bus);
}

#[test]
fn private_bus_auth_cache_unarmed_path_keeps_live_queries() {
    use crate::test_private_bus::BusMonitor;
    let bus = PrivateBus::start();
    let monitor = BusMonitor::start(&bus);
    let server = bus.session();
    let owner = bus.session();
    owner
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    serve_intent_endpoint(&server, PlannerEndpoint::without_intent_store());
    let owner_proxy = intent_proxy(&owner);
    let outsider = bus.session();
    let outsider_proxy = intent_proxy(&outsider);
    let _setup = monitor.segment(&server, 1);

    // Without the ordered cache every authorized route call performs the
    // same live queries, and the owner decision is re-evaluated.
    discovery_accepted(&owner_proxy, "auth-cache", 0);
    let first_owner = monitor.segment(&server, 2);
    assert_eq!(
        daemon_call_count(&first_owner, "GetConnectionUnixUser"),
        1,
        "{first_owner:?}"
    );
    assert_eq!(
        daemon_call_count(&first_owner, "GetId"),
        1,
        "{first_owner:?}"
    );
    assert_eq!(
        daemon_call_count(&first_owner, "GetNameOwner"),
        1,
        "{first_owner:?}"
    );

    discovery_rejected(&outsider_proxy, "auth-cache", 1, "not-compositor-owner");
    let outsider_calls = monitor.segment(&server, 3);
    assert_eq!(
        daemon_call_count(&outsider_calls, "GetConnectionUnixUser"),
        1,
        "{outsider_calls:?}"
    );
    assert_eq!(
        daemon_call_count(&outsider_calls, "GetId"),
        1,
        "{outsider_calls:?}"
    );
    assert_eq!(
        daemon_call_count(&outsider_calls, "GetNameOwner"),
        1,
        "{outsider_calls:?}"
    );

    discovery_accepted(&owner_proxy, "auth-cache", 2);
    let second_owner = monitor.segment(&server, 4);
    assert_eq!(
        daemon_call_count(&second_owner, "GetConnectionUnixUser"),
        1,
        "{second_owner:?}"
    );
    assert_eq!(
        daemon_call_count(&second_owner, "GetId"),
        1,
        "{second_owner:?}"
    );
    assert_eq!(
        daemon_call_count(&second_owner, "GetNameOwner"),
        1,
        "{second_owner:?}"
    );

    owner
        .release_name(kwin_service())
        .expect("release KWin name");
    discovery_rejected(&owner_proxy, "auth-cache", 3, "namespace-unavailable");
    let loss_calls = monitor.segment(&server, 5);
    assert_eq!(
        daemon_call_count(&loss_calls, "GetConnectionUnixUser"),
        1,
        "{loss_calls:?}"
    );
    assert_eq!(daemon_call_count(&loss_calls, "GetId"), 1, "{loss_calls:?}");
    assert_eq!(
        daemon_call_count(&loss_calls, "GetNameOwner"),
        1,
        "{loss_calls:?}"
    );

    drop(outsider_proxy);
    drop(outsider);
    drop(owner_proxy);
    drop(owner);
    server.close().expect("close serving connection");
    drop(monitor);
    drop(bus);
}

fn gnome_trusted_name() -> &'static str {
    Host::Gnome.trusted_owner_name()
}

/// Same-UID read used as a causal drainer barrier: its handler waits
/// for the ordered stream to process everything received before the
/// read, so any reply proves earlier owner signals (and their
/// teardown) were already applied by the drainer. No sleeps.
fn read_world_barrier(proxy: &zbus::blocking::Proxy<'_>) -> serde_json::Value {
    use crate::world_service::READ_METHOD;
    serde_json::from_str(&call_intent(
        proxy,
        READ_METHOD,
        r#"{"v":4,"req":"owner-barrier"}"#,
    ))
    .expect("barrier reply is JSON")
}

fn capture_reply(
    proxy: &zbus::blocking::Proxy<'_>,
    adapter: &str,
    generation: &str,
    source: &str,
    seq: u64,
) -> serde_json::Value {
    use crate::world_service::WORLD_METHOD;
    serde_json::from_str(&call_intent(
        proxy,
        WORLD_METHOD,
        &capture_envelope(adapter, generation, source, seq),
    ))
    .expect("capture reply is JSON")
}

#[test]
fn gnome_selected_owner_loss_drops_bound_session_and_completes_waiter() {
    use crate::world_service::WAIT_METHOD;
    let bus = PrivateBus::start();
    let root = fresh_intent_root().expect("intent root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root);
    let world = endpoint.world.clone();
    let (server, _auth, observer) = serve_world_armed(&bus, endpoint);

    let owner_a = bus.session();
    owner_a
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy_a = intent_proxy(&owner_a);
    let generation = discover_full(&proxy_a, "gnome-adapter", "hs-loss-1");
    let accepted = capture_reply(&proxy_a, "gnome-adapter", &generation, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");

    // Park the actuator wait on its own thread, then lose the name.
    // Every interleaving resolves to a rejection: displaced waiter
    // (generation-mismatch), lost receipt fence at registration
    // (not-compositor-owner), or receipt authorization failure
    // (namespace-unavailable). The reply itself is the barrier.
    let (tx, rx) = std::sync::mpsc::channel();
    let waiter_conn = owner_a.clone();
    let wait_req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"gnome-adapter\",\
          \"nonce\":\"wait-loss-1\",\"cursor\":\"0\"}}"
    );
    std::thread::spawn(move || {
        let proxy = intent_proxy(&waiter_conn);
        let reply: (String,) = proxy.call(WAIT_METHOD, &(wait_req,)).expect("wait answers");
        let _ = tx.send(reply.0);
    });
    owner_a
        .release_name(gnome_trusted_name())
        .expect("release GNOME Shell name");
    let wait_reply: serde_json::Value = serde_json::from_str(
        &rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("wait completes on owner loss, never sleeps the lease"),
    )
    .expect("wait reply is JSON");
    assert_eq!(wait_reply["outcome"], "rejected", "{wait_reply}");
    assert!(
        [
            "generation-mismatch",
            "not-compositor-owner",
            "namespace-unavailable"
        ]
        .contains(&wait_reply["kind"].as_str().unwrap_or_default()),
        "unexpected wait refusal kind: {wait_reply}"
    );

    // Causal barrier: a fresh same-UID read is processed only after
    // the drainer applied the loss signal and its teardown.
    let barrier = read_world_barrier(&proxy_a);
    assert_eq!(barrier["outcome"], "rejected", "{barrier}");
    assert_eq!(barrier["kind"], "not-ready", "{barrier}");
    let rotated = barrier["gen"].as_str().expect("barrier gen").to_owned();
    assert_ne!(rotated, generation, "loss must rotate the bound session");
    assert_eq!(world.generation(), rotated);

    // The successor binds a fresh session; the old generation is dead.
    let owner_b = bus.session();
    owner_b
        .request_name(gnome_trusted_name())
        .expect("successor claims GNOME Shell name");
    let proxy_b = intent_proxy(&owner_b);
    let successor_gen = discover_full(&proxy_b, "gnome-adapter-b", "hs-loss-2");
    assert_ne!(successor_gen, generation);
    let accepted = capture_reply(&proxy_b, "gnome-adapter-b", &successor_gen, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");
    let stale = capture_reply(&proxy_b, "gnome-adapter", &generation, "src-2", 2);
    assert_eq!(stale["outcome"], "rejected", "{stale}");
    assert_eq!(stale["kind"], "generation-mismatch", "{stale}");

    drop(proxy_a);
    drop(proxy_b);
    drop(owner_a);
    drop(owner_b);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_selected_owner_replacement_drops_bound_session() {
    let bus = PrivateBus::start();
    let root = fresh_intent_root().expect("intent root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root);
    let world = endpoint.world.clone();
    let (server, _auth, observer) = serve_world_armed(&bus, endpoint);

    let owner_a = bus.session();
    owner_a
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy_a = intent_proxy(&owner_a);
    let generation = discover_full(&proxy_a, "gnome-adapter", "hs-repl-1");
    let accepted = capture_reply(&proxy_a, "gnome-adapter", &generation, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");
    drop(proxy_a);

    // Queue the successor's claim, then disconnect the incumbent so
    // the daemon transfers the name in a single replacement signal.
    let owner_b = bus.session();
    let (tx, rx) = std::sync::mpsc::channel();
    let claim_conn = owner_b.clone();
    std::thread::spawn(move || {
        claim_conn
            .request_name(gnome_trusted_name())
            .expect("successor claim granted");
        let _ = tx.send(());
    });
    owner_a.close().expect("disconnect incumbent Shell owner");
    rx.recv_timeout(std::time::Duration::from_secs(10))
        .expect("successor claim granted after transfer");

    let proxy_b = intent_proxy(&owner_b);
    let barrier = read_world_barrier(&proxy_b);
    let rotated = barrier["gen"].as_str().expect("barrier gen").to_owned();
    assert_ne!(
        rotated, generation,
        "replacement must rotate the bound session before any new handshake"
    );
    assert_eq!(world.generation(), rotated);

    let successor_gen = discover_full(&proxy_b, "gnome-adapter-b", "hs-repl-2");
    assert_ne!(successor_gen, generation);
    let accepted = capture_reply(&proxy_b, "gnome-adapter-b", &successor_gen, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");

    drop(proxy_b);
    drop(owner_b);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_selected_owner_same_sender_reacquisition_drops_session() {
    let bus = PrivateBus::start();
    let root = fresh_intent_root().expect("intent root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root);
    let world = endpoint.world.clone();
    let (server, _auth, observer) = serve_world_armed(&bus, endpoint);

    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy = intent_proxy(&owner);
    let generation = discover_full(&proxy, "gnome-adapter", "hs-reacq-1");
    let accepted = capture_reply(&proxy, "gnome-adapter", &generation, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");

    // Loss followed by reacquisition by the very same unique sender:
    // the old session is still dropped at the loss.
    owner
        .release_name(gnome_trusted_name())
        .expect("release GNOME Shell name");
    owner
        .request_name(gnome_trusted_name())
        .expect("same sender reacquires GNOME Shell name");
    let barrier = read_world_barrier(&proxy);
    let rotated = barrier["gen"].as_str().expect("barrier gen").to_owned();
    assert_ne!(
        rotated, generation,
        "same-sender reacquisition must not revive the dropped session"
    );
    assert_eq!(world.generation(), rotated);
    let stale = capture_reply(&proxy, "gnome-adapter", &generation, "src-2", 2);
    assert_eq!(stale["outcome"], "rejected", "{stale}");
    assert_eq!(stale["kind"], "generation-mismatch", "{stale}");

    // A fresh handshake on the reacquired name binds a new session.
    let fresh_gen = discover_full(&proxy, "gnome-adapter-2", "hs-reacq-2");
    assert_ne!(fresh_gen, generation);
    let accepted = capture_reply(&proxy, "gnome-adapter-2", &fresh_gen, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");

    drop(proxy);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_selected_owner_unbound_loss_keeps_generation() {
    let bus = PrivateBus::start();
    let root = fresh_intent_root().expect("intent root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root);
    let world = endpoint.world.clone();
    let (server, _auth, observer) = serve_world_armed(&bus, endpoint);
    let unbound_gen = world.generation();

    // Initial acquisition before any handshake rotates nothing.
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy = intent_proxy(&owner);
    let barrier = read_world_barrier(&proxy);
    assert_eq!(
        barrier["gen"].as_str(),
        Some(unbound_gen.as_str()),
        "unbound acquisition must not rotate: {barrier}"
    );

    // Loss before any handshake also rotates nothing.
    owner
        .release_name(gnome_trusted_name())
        .expect("release GNOME Shell name");
    let barrier = read_world_barrier(&proxy);
    assert_eq!(
        barrier["gen"].as_str(),
        Some(unbound_gen.as_str()),
        "unbound loss must not rotate: {barrier}"
    );
    assert_eq!(world.generation(), unbound_gen);

    drop(proxy);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn kde_selected_owner_reacquisition_keeps_bound_session() {
    let bus = PrivateBus::start();
    let endpoint = PlannerEndpoint::without_intent_store();
    let world = endpoint.world.clone();
    let (server, _auth, observer) = serve_world_armed(&bus, endpoint);

    let owner = bus.session();
    owner.request_name(kwin_service()).expect("claim KWin name");
    let proxy = intent_proxy(&owner);
    let generation = discover_full(&proxy, "kde-adapter", "hs-kde-1");
    let accepted = capture_reply(&proxy, "kde-adapter", &generation, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");

    // KDE contrast: loss plus same-sender reacquisition keeps the
    // bound session, generation, and accepted presentation.
    owner
        .release_name(kwin_service())
        .expect("release KWin name");
    owner
        .request_name(kwin_service())
        .expect("same sender reacquires KWin name");
    let barrier = read_world_barrier(&proxy);
    assert_eq!(
        barrier["gen"].as_str(),
        Some(generation.as_str()),
        "KDE must not rotate on owner loss: {barrier}"
    );
    assert_eq!(world.generation(), generation);
    let accepted = capture_reply(&proxy, "kde-adapter", &generation, "src-2", 2);
    assert_eq!(accepted["ready"], true, "{accepted}");

    drop(proxy);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_selected_owner_stale_handshake_cannot_reset_successor_session() {
    use crate::world_service::DISCOVERY_METHOD;
    let bus = PrivateBus::start();
    let root = fresh_intent_root().expect("intent root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root);
    let world = endpoint.world.clone();
    let (server, _auth, observer) = serve_world_armed(&bus, endpoint);

    let owner_a = bus.session();
    owner_a
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy_a = intent_proxy(&owner_a);
    let generation = discover_full(&proxy_a, "gnome-adapter", "hs-race-1");
    let accepted = capture_reply(&proxy_a, "gnome-adapter", &generation, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");

    // A handshake is in flight from the incumbent when its name is
    // lost. Every interleaving is safe: refused at receipt or at the
    // commit fence, or linearized before the loss and then dropped
    // with the old session. The successor session must survive.
    let (tx, rx) = std::sync::mpsc::channel();
    let stale_conn = owner_a.clone();
    let stale_req = handshake_request("stale-adapter", "hs-stale-race");
    std::thread::spawn(move || {
        let proxy = intent_proxy(&stale_conn);
        let reply: (String,) = proxy
            .call(DISCOVERY_METHOD, &(stale_req,))
            .expect("stale handshake answers");
        let _ = tx.send(reply.0);
    });
    owner_a
        .release_name(gnome_trusted_name())
        .expect("release GNOME Shell name");

    let owner_b = bus.session();
    owner_b
        .request_name(gnome_trusted_name())
        .expect("successor claims GNOME Shell name");
    let proxy_b = intent_proxy(&owner_b);
    let successor_gen = discover_full(&proxy_b, "gnome-adapter-b", "hs-race-2");
    assert_ne!(successor_gen, generation);
    let accepted = capture_reply(&proxy_b, "gnome-adapter-b", &successor_gen, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");

    let stale_reply: serde_json::Value = serde_json::from_str(
        &rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("stale handshake resolves"),
    )
    .expect("stale reply is JSON");
    let refused = stale_reply["outcome"] == "rejected"
        && ["not-compositor-owner", "namespace-unavailable"]
            .contains(&stale_reply["kind"].as_str().unwrap_or_default());
    let linearized_before_loss = stale_reply["type"] == "handshake-reply"
        && stale_reply["gen"].as_str() != Some(successor_gen.as_str());
    assert!(
        refused || linearized_before_loss,
        "stale handshake must never bind the successor generation: {stale_reply}"
    );
    let accepted = capture_reply(&proxy_b, "gnome-adapter-b", &successor_gen, "src-2", 2);
    assert_eq!(accepted["ready"], true, "{accepted}");
    assert_eq!(world.generation(), successor_gen);

    drop(proxy_a);
    drop(proxy_b);
    drop(owner_a);
    drop(owner_b);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_selected_owner_inflight_capture_never_applies_after_loss() {
    use crate::world_service::WORLD_METHOD;
    let bus = PrivateBus::start();
    let root = fresh_intent_root().expect("intent root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root);
    let world = endpoint.world.clone();
    let (server, _auth, observer) = serve_world_armed(&bus, endpoint);

    let owner_a = bus.session();
    owner_a
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy_a = intent_proxy(&owner_a);
    let generation = discover_full(&proxy_a, "gnome-adapter", "hs-cap-1");
    let accepted = capture_reply(&proxy_a, "gnome-adapter", &generation, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");

    // A capture is in flight when the name is lost. It either
    // linearized before the loss (ready bound to the old generation,
    // whose session is then dropped) or refuses; it can never apply
    // to the successor session.
    let (tx, rx) = std::sync::mpsc::channel();
    let stale_conn = owner_a.clone();
    let stale_env = capture_envelope("gnome-adapter", &generation, "src-2", 2);
    std::thread::spawn(move || {
        let proxy = intent_proxy(&stale_conn);
        let reply: (String,) = proxy
            .call(WORLD_METHOD, &(stale_env,))
            .expect("inflight capture answers");
        let _ = tx.send(reply.0);
    });
    owner_a
        .release_name(gnome_trusted_name())
        .expect("release GNOME Shell name");

    let owner_b = bus.session();
    owner_b
        .request_name(gnome_trusted_name())
        .expect("successor claims GNOME Shell name");
    let proxy_b = intent_proxy(&owner_b);
    let successor_gen = discover_full(&proxy_b, "gnome-adapter-b", "hs-cap-2");
    assert_ne!(successor_gen, generation);
    let accepted = capture_reply(&proxy_b, "gnome-adapter-b", &successor_gen, "src-1", 1);
    assert_eq!(accepted["ready"], true, "{accepted}");

    let stale_reply: serde_json::Value = serde_json::from_str(
        &rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("inflight capture resolves"),
    )
    .expect("stale reply is JSON");
    let linearized_before_loss =
        stale_reply["ready"] == true && stale_reply["gen"].as_str() == Some(generation.as_str());
    let refused = stale_reply["outcome"] == "rejected";
    assert!(
        linearized_before_loss || refused,
        "inflight capture must bind only the dropped generation or refuse: {stale_reply}"
    );
    let accepted = capture_reply(&proxy_b, "gnome-adapter-b", &successor_gen, "src-2", 2);
    assert_eq!(accepted["ready"], true, "{accepted}");
    assert_eq!(world.generation(), successor_gen);

    drop(proxy_a);
    drop(proxy_b);
    drop(owner_a);
    drop(owner_b);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}
