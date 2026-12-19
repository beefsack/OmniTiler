// Production D-Bus tests for `RestoreShortcutPreimage` on the private
// bus harness. Every endpoint is configured with a temp ledger path
// through the builder seam, so no test touches the user's real
// `$XDG_CONFIG_HOME` ledger.

fn shortcut_restore_error_name(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, _, _) => name.to_string(),
        other => panic!("expected a D-Bus method error, got {other:?}"),
    }
}

fn shortcut_restore_call(proxy: &zbus::blocking::Proxy<'_>) -> Result<(), zbus::Error> {
    proxy.call("RestoreShortcutPreimage", &())
}

fn claim_gnome_shell_name(connection: &Connection) {
    let service: zbus::names::BusName<'_> = Host::Gnome
        .trusted_owner_name()
        .try_into()
        .expect("gnome shell service name");
    connection
        .request_name(service.clone())
        .expect("request GNOME Shell name on private bus");
    let proxy = zbus::blocking::fdo::DBusProxy::new(connection).expect("bus proxy");
    let ours = connection.unique_name().map(|name| name.to_string());
    let start = std::time::Instant::now();
    loop {
        match proxy.get_name_owner(service.clone()) {
            Ok(owner) if Some(owner.to_string()) == ours => return,
            _ if start.elapsed() < std::time::Duration::from_secs(5) => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            _ => panic!("could not claim GNOME Shell name on private bus"),
        }
    }
}

fn shortcut_ledger_path(root: &std::path::Path) -> std::path::PathBuf {
    root.join(super::shortcut_preimage::GNOME_SHORTCUT_PREIMAGE_FILE)
}

fn serve_shortcut_endpoint(
    server: &Connection,
    host: Host,
    ledger_path: &std::path::Path,
) -> std::path::PathBuf {
    let root = fresh_intent_root().expect("create shortcut intent root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(host, root.clone())
        .with_shortcut_preimage_path(ledger_path.to_path_buf());
    serve_intent_endpoint(server, endpoint);
    root
}

fn write_pending_shortcut_ledger(path: &std::path::Path) {
    use tiler_settings::preimage_ledger::ShortcutPreimageLedger;
    let mut ledger =
        ShortcutPreimageLedger::<Vec<String>>::open(path).expect("open temp shortcut ledger");
    ledger
        .prepare(
            "test-key",
            vec!["<Super>Tab".to_owned()],
            vec!["<Alt>Tab".to_owned()],
        )
        .expect("prepare pending shortcut entry");
}

fn write_empty_shortcut_ledger(path: &std::path::Path) {
    use tiler_settings::preimage_ledger::ShortcutPreimageLedger;
    let mut ledger =
        ShortcutPreimageLedger::<Vec<String>>::open(path).expect("open temp shortcut ledger");
    ledger
        .prepare(
            "test-key",
            vec!["<Super>Tab".to_owned()],
            vec!["<Alt>Tab".to_owned()],
        )
        .expect("prepare shortcut entry");
    ledger
        .confirm_restored("test-key", &vec!["<Super>Tab".to_owned()])
        .expect("confirm restored back to empty");
}

#[test]
fn shortcut_restore_gnome_owner_succeeds_with_no_ledger() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    let intent_root = serve_shortcut_endpoint(&server, Host::Gnome, &ledger);
    let client = bus.session();
    claim_gnome_shell_name(&client);
    let proxy = intent_proxy(&client);
    shortcut_restore_call(&proxy).expect("empty missing ledger must succeed");
    assert!(!ledger.exists(), "no-ledger restore must create nothing");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

#[test]
fn shortcut_restore_gnome_owner_succeeds_with_empty_ledger() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    write_empty_shortcut_ledger(&ledger);
    let before = std::fs::read(&ledger).expect("read empty ledger bytes");
    let intent_root = serve_shortcut_endpoint(&server, Host::Gnome, &ledger);
    let client = bus.session();
    claim_gnome_shell_name(&client);
    let proxy = intent_proxy(&client);
    shortcut_restore_call(&proxy).expect("valid empty ledger must succeed");
    assert_eq!(
        std::fs::read(&ledger).expect("re-read empty ledger"),
        before
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

#[test]
fn shortcut_restore_gnome_owner_pending_ledger_is_unavailable() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    write_pending_shortcut_ledger(&ledger);
    let before = std::fs::read(&ledger).expect("read pending ledger bytes");
    let intent_root = serve_shortcut_endpoint(&server, Host::Gnome, &ledger);
    let client = bus.session();
    claim_gnome_shell_name(&client);
    let proxy = intent_proxy(&client);
    let error = shortcut_restore_call(&proxy).expect_err("pending entries must not claim restore");
    assert_eq!(
        shortcut_restore_error_name(error),
        "com.omnitiler.Planner1.Unavailable"
    );
    assert_eq!(
        std::fs::read(&ledger).expect("re-read pending ledger"),
        before,
        "pending ledger bytes must be preserved"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

#[test]
fn shortcut_restore_gnome_owner_corrupt_ledger_is_unavailable() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    std::fs::write(&ledger, b"not a ledger").expect("write corrupt ledger");
    let intent_root = serve_shortcut_endpoint(&server, Host::Gnome, &ledger);
    let client = bus.session();
    claim_gnome_shell_name(&client);
    let proxy = intent_proxy(&client);
    let error = shortcut_restore_call(&proxy).expect_err("corrupt ledger must not succeed");
    assert_eq!(
        shortcut_restore_error_name(error),
        "com.omnitiler.Planner1.Unavailable"
    );
    assert_eq!(
        std::fs::read(&ledger).expect("re-read corrupt ledger"),
        b"not a ledger",
        "corrupt ledger bytes must be preserved"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

#[test]
fn shortcut_restore_gnome_non_owner_is_unauthorized_before_filesystem() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    // A corrupt ledger would answer Unavailable if the filesystem were
    // consulted first; Unauthorized proves auth runs before any access.
    std::fs::write(&ledger, b"not a ledger").expect("write corrupt ledger");
    let intent_root = serve_shortcut_endpoint(&server, Host::Gnome, &ledger);
    // The Shell name is owned by a different connection: this caller is
    // same-UID but not the current selected GNOME Shell owner.
    let shell = bus.session();
    claim_gnome_shell_name(&shell);
    let outsider = bus.session();
    let proxy = intent_proxy(&outsider);
    let error = shortcut_restore_call(&proxy).expect_err("non-owner must be unauthorized");
    assert_eq!(
        shortcut_restore_error_name(error),
        "com.omnitiler.Planner1.Unauthorized"
    );
    assert_eq!(
        std::fs::read(&ledger).expect("re-read corrupt ledger"),
        b"not a ledger"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

#[test]
fn shortcut_restore_kde_same_uid_is_unsupported_operation() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    // Corrupt on purpose: UnsupportedOperation (not Unavailable) proves
    // the KDE host gate runs before any filesystem access.
    std::fs::write(&ledger, b"not a ledger").expect("write corrupt ledger");
    let intent_root = serve_shortcut_endpoint(&server, Host::Kde, &ledger);
    let client = bus.session();
    let proxy = intent_proxy(&client);
    let error = shortcut_restore_call(&proxy).expect_err("KDE host must be unsupported");
    assert_eq!(
        shortcut_restore_error_name(error),
        "com.omnitiler.Planner1.UnsupportedOperation"
    );
    assert_eq!(
        std::fs::read(&ledger).expect("re-read corrupt ledger"),
        b"not a ledger",
        "KDE refusal must preserve ledger bytes"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}
