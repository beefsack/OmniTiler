#[test]
fn gnome_test_endpoint_leaves_shortcut_replay_disabled() {
    let root = std::path::PathBuf::from("/nonexistent-intent-root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root);
    assert!(
        endpoint.shortcut_preimage_path.is_none(),
        "test constructors must not attach a shortcut ledger"
    );
}

#[test]
fn contract_identity_is_exact() {
    assert_eq!(SERVICE, "com.omnitiler.Planner");
    assert_eq!(OBJECT, "/com/omnitiler/Planner");
    assert_eq!(INTERFACE, "com.omnitiler.Planner1");
}

#[test]
fn endpoint_is_single_flight_shared() {
    let endpoint = PlannerEndpoint::without_intent_store();
    let cloned = endpoint.clone();
    assert!(Arc::ptr_eq(&endpoint.intent_lock, &cloned.intent_lock));
    assert!(Arc::ptr_eq(&endpoint.preimage_lock, &cloned.preimage_lock));
    assert!(
        !Arc::ptr_eq(&endpoint.intent_lock, &endpoint.preimage_lock),
        "intent and preimage slots admit on independent locks"
    );
    assert_eq!(
        endpoint.world.generation(),
        cloned.world.generation(),
        "cloned endpoints share one world backend"
    );
}

#[test]
fn intent_lock_is_independent_of_world_lock() {
    // Holding the world single-flight guard must not contend the intent
    // lock: a settled-intent call overlapping a world flight is admitted
    // on its own mutex instead of surfacing busy.
    let endpoint = PlannerEndpoint::without_intent_store();
    let held = endpoint.clone();
    let _world_guard = held
        .world
        .try_acquire_guard()
        .expect("world lock idle in test");
    assert!(
        endpoint.intent_lock.try_lock().is_some(),
        "intent admission must not wait on the world lock"
    );
}

#[test]
fn single_flight_is_non_queuing_bounded() {
    let endpoint = PlannerEndpoint::without_intent_store();
    let guard = endpoint.intent_lock.try_lock();
    assert!(guard.is_some(), "idle endpoint must acquire");
    assert!(
        endpoint.intent_lock.try_lock().is_none(),
        "contended endpoint must fail fast instead of queueing verify work"
    );
    drop(guard);
    assert!(endpoint.intent_lock.try_lock().is_some());
}

#[test]
fn intent_constructors_scope_the_store() {
    // Construction never touches disk: the hermetic seam roots the store
    // at a private directory, and the absent seam disables persistence.
    assert!(
        PlannerEndpoint::without_intent_store()
            .intent_store
            .is_none()
    );
    assert!(
        PlannerEndpoint::without_intent_store()
            .preimage_store
            .is_none()
    );
    let root = std::path::PathBuf::from("/nonexistent-intent-root");
    assert!(
        PlannerEndpoint::with_intent_root(root.clone())
            .intent_store
            .is_some()
    );
    assert!(
        PlannerEndpoint::with_intent_root(root)
            .preimage_store
            .is_some()
    );
}

#[test]
fn fresh_intent_root_same_clock_is_unique_and_private() {
    use std::os::unix::fs::PermissionsExt;

    const THREADS: usize = 8;
    const PER_THREAD: usize = 200;
    let fixed_nanos: u128 = 1_700_000_000_000_000_000;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);
    for _ in 0..THREADS {
        let b = barrier.clone();
        handles.push(std::thread::spawn(move || {
            b.wait();
            let mut created = Vec::with_capacity(PER_THREAD);
            for _ in 0..PER_THREAD {
                let path = fresh_intent_root_with_nanos(fixed_nanos)
                    .expect("same-clock fresh_intent_root_with_nanos must succeed");
                let mode = std::fs::metadata(&path)
                    .expect("created intent root metadata")
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(
                    mode, 0o700,
                    "intent root must have private 0700 permissions"
                );
                created.push(path);
            }
            created
        }));
    }
    let mut seen = std::collections::HashSet::with_capacity(THREADS * PER_THREAD);
    for handle in handles {
        for path in handle.join().expect("stress worker thread panicked") {
            assert!(seen.insert(path.clone()), "duplicate intent root: {path:?}");
            let _ = std::fs::remove_dir_all(&path);
        }
    }
    assert_eq!(seen.len(), THREADS * PER_THREAD);
}
