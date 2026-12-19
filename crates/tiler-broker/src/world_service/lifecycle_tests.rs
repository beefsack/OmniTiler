// GN5 selected-owner fence regressions for the world service
// boundary. Included into `world_service::tests` so helpers in the
// parent test module stay in scope.

#[test]
fn gnome_selected_owner_teardown_rotates_only_bound_world_and_displaces_waiter() {
    use std::task::{Context, Waker};
    let service = WorldService::with_host(Host::Gnome);
    let unbound_gen = service.generation();
    service.drop_selected_owner_session();
    assert_eq!(
        service.generation(),
        unbound_gen,
        "an unbound world must not rotate on owner loss"
    );
    let (generation, _) = discovered_generation(&service);
    // Park deterministically: one poll registers synchronously.
    let mut wait = service.wait_for_wake_call_fenced(
        "adapter-1".to_owned(),
        generation.clone(),
        "wait-gnome-loss".to_owned(),
        0,
        Arc::new(|| true),
    );
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    assert!(
        Pin::new(&mut wait).poll(&mut cx).is_pending(),
        "wait must park on the bound session"
    );
    service.drop_selected_owner_session();
    let rotated = service.generation();
    assert_ne!(rotated, generation, "bound GNOME session must rotate");
    match Pin::new(&mut wait).poll(&mut cx) {
        Poll::Ready(call) => {
            let value: serde_json::Value =
                serde_json::from_str(&call.body).expect("valid JSON");
            assert_eq!(value["outcome"], "rejected");
            assert_eq!(value["kind"], "generation-mismatch");
            assert_eq!(value["gen"].as_str(), Some(rotated.as_str()));
        }
        Poll::Pending => panic!("displaced waiter must complete immediately"),
    }
    // A second loss on the now-unbound world rotates nothing further.
    service.drop_selected_owner_session();
    assert_eq!(service.generation(), rotated);
}

#[test]
fn kde_selected_owner_teardown_leaves_bound_session_and_waiter() {
    use std::task::{Context, Waker};
    let service = WorldService::with_host(Host::Kde);
    let (generation, _) = discovered_generation(&service);
    let mut wait = service.wait_for_wake_call(
        "adapter-1".to_owned(),
        generation.clone(),
        "wait-kde-loss".to_owned(),
        0,
    );
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    assert!(Pin::new(&mut wait).poll(&mut cx).is_pending());
    service.drop_selected_owner_session();
    assert_eq!(
        service.generation(),
        generation,
        "KDE keeps its transition semantics: no rotation on owner loss"
    );
    assert!(
        Pin::new(&mut wait).poll(&mut cx).is_pending(),
        "KDE waiter stays parked after owner loss"
    );
    queue_select_numbered(&service, &generation, "1");
    match Pin::new(&mut wait).poll(&mut cx) {
        Poll::Ready(call) => {
            let value: serde_json::Value =
                serde_json::from_str(&call.body).expect("valid JSON");
            assert_eq!(value["outcome"], "wake");
            assert_eq!(value["gen"], serde_json::Value::String(generation));
        }
        Poll::Pending => panic!("queued work must wake the KDE waiter"),
    }
}

#[test]
fn gnome_selected_owner_fenced_discover_revalidates_under_backend_lock() {
    let service = WorldService::with_host(Host::Gnome);
    let (generation, _) = discovered_generation(&service);
    // Hold the backend lock: the fenced commit cannot evaluate its
    // fence until the lock releases, so flipping the fence before
    // release causally decides the verdict with no timing race.
    let guard = service.backend.lock().unwrap();
    let allowed = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = {
        let service = service.clone();
        let allowed = Arc::clone(&allowed);
        let request = handshake_request("adapter-stale", "req-stale");
        std::thread::spawn(move || {
            let result = service
                .discover_call_fenced_armed(&request, Some(&|| allowed.load(Ordering::SeqCst)), false, None);
            let _ = tx.send(result.map(|call| call.is_some()));
        })
    };
    allowed.store(false, Ordering::SeqCst);
    drop(guard);
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("fenced commit resolves"),
        Ok(false),
        "a superseded receipt must refuse at commit"
    );
    worker.join().expect("worker finishes");
    assert_eq!(
        service.generation(),
        generation,
        "the refused handshake must not reset the bound session"
    );
    // The same commit with a current fence lands normally.
    let committed = service
        .discover_call_fenced_armed(
            &handshake_request("adapter-stale", "req-stale"),
            Some(&|| true),
            false,
            None,
        )
        .expect("in-band handshake")
        .expect("current fence commits");
    assert_ne!(&*committed.summary.generation, generation.as_str());
}

#[test]
fn gnome_selected_owner_fenced_capture_refuses_without_evaluating() {
    let service = WorldService::with_host(Host::Gnome);
    let (generation, _) = discovered_generation(&service);
    let settings = suspension_settings(&service, &generation);
    assert_eq!(settings["status"], "accepted");
    queue_select_numbered(&service, &generation, "1");
    // GNOME-valid facts: no KDE gesture-lane keys (those refuse as
    // unknown-field on the GNOME host), one complete screen.
    let inner = "{\
      \"screens\":[{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
      \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
      \"identity\":{\"manufacturer\":null,\"model\":null,\"serial\":null,\
      \"connector\":null}}],\
      \"windows\":[],\"closed\":[],\"native\":[],\
      \"focused\":\"\",\"foregroundKnown\":false,\
      \"complete\":true,\"gesture\":false,\"cursor\":null,\
      \"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
      \"actionOutputs\":[\"DP-1\"],\
      \"presentation\":{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
      \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\
      \"frame\":null,\"chordHeld\":false,\"moveWindow\":\"\",\
      \"pagerOrder\":[],\"pagerFrames\":[],\"witness\":null,\
      \"foregroundOut\":null},\
      \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\
      \"rendererInput\":null}"
        .to_owned();
    let envelope = format!(
        "{{\"v\":4,\"adapter\":\"adapter-1\",\"gen\":\"{generation}\",\
          \"source\":\"src-fenced\",\"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\
          \"report\":{inner}}}"
    );
    assert!(
        service
            .evaluate_capture_call_fenced_armed(&envelope, Some(&|| false), false)
            .expect("in-band")
            .is_none(),
        "a superseded receipt must refuse the capture commit"
    );
    let take = |service: &WorldService| {
        let body = service
            .take_result(
                ":1.42",
                &format!(
                    "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
                      \"clientCmd\":\"1\"}}"
                ),
            )
            .expect("take routes");
        serde_json::from_str::<serde_json::Value>(&body).expect("valid JSON")
    };
    assert_eq!(
        take(&service)["outcome"],
        "pending",
        "the refused capture must not drain queued work"
    );
    let committed = service
        .evaluate_capture_call_fenced_armed(&envelope, Some(&|| true), false)
        .expect("in-band capture")
        .expect("current fence commits");
    let reply: serde_json::Value = serde_json::from_str(&committed.body).expect("valid JSON");
    assert_eq!(reply["ready"], true, "{reply}");
    assert_eq!(
        take(&service)["outcome"],
        "ready",
        "the committed capture drains the queued command"
    );
}

#[test]
fn gnome_selected_owner_wait_fence_gates_registration_and_parked_polls() {
    use std::task::{Context, Waker};
    let service = WorldService::with_host(Host::Gnome);
    let (generation, _) = discovered_generation(&service);
    let allowed = Arc::new(AtomicBool::new(false));
    let fence = {
        let allowed = Arc::clone(&allowed);
        Arc::new(move || allowed.load(Ordering::SeqCst)) as Arc<dyn Fn() -> bool + Send + Sync>
    };
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    // Registration with a lost fence refuses without parking.
    let mut refused = service.wait_for_wake_call_fenced(
        "adapter-1".to_owned(),
        generation.clone(),
        "wait-fence-refused".to_owned(),
        0,
        Arc::clone(&fence),
    );
    match Pin::new(&mut refused).poll(&mut cx) {
        Poll::Ready(call) => {
            let value: serde_json::Value =
                serde_json::from_str(&call.body).expect("valid JSON");
            assert_eq!(value["outcome"], "rejected");
            assert_eq!(value["kind"], "not-compositor-owner");
        }
        Poll::Pending => panic!("lost fence must not park a waiter"),
    }
    assert_eq!(
        service.backend.lock().unwrap().broker.waiter_nonce(),
        None,
        "a refused wait leaves no parked slot"
    );
    // Parked with a current fence, then the fence is lost: the next
    // poll refuses and clears the slot instead of holding authority.
    allowed.store(true, Ordering::SeqCst);
    let mut parked = service.wait_for_wake_call_fenced(
        "adapter-1".to_owned(),
        generation.clone(),
        "wait-fence-parked".to_owned(),
        0,
        fence,
    );
    assert!(Pin::new(&mut parked).poll(&mut cx).is_pending());
    allowed.store(false, Ordering::SeqCst);
    match Pin::new(&mut parked).poll(&mut cx) {
        Poll::Ready(call) => {
            let value: serde_json::Value =
                serde_json::from_str(&call.body).expect("valid JSON");
            assert_eq!(value["outcome"], "rejected");
            assert_eq!(value["kind"], "not-compositor-owner");
        }
        Poll::Pending => panic!("lost fence must end a parked wait"),
    }
    assert_eq!(service.backend.lock().unwrap().broker.waiter_nonce(), None);
}
