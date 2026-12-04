#[test]
fn same_uid_accepts() {
    let expected = rustix::process::geteuid().as_raw();
    assert!(caller_uid_authorized(Some(expected), expected));
}

#[test]
fn differing_uid_rejects() {
    let expected = rustix::process::geteuid().as_raw();
    let differing = expected.wrapping_add(1);
    assert_ne!(differing, expected);
    assert!(!caller_uid_authorized(Some(differing), expected));
    assert!(!caller_uid_authorized(
        Some(expected.wrapping_add(1000)),
        expected
    ));
}

#[test]
fn unavailable_uid_rejects() {
    let expected = rustix::process::geteuid().as_raw();
    assert!(!caller_uid_authorized(None, expected));
}
