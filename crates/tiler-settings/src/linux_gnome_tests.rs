use super::*;
use std::collections::BTreeSet;
use std::sync::Mutex as StdMutex;

#[derive(Default)]
struct FakeRunner {
    values: StdMutex<BTreeMap<String, String>>,
    set_calls: StdMutex<Vec<String>>,
    /// Key whose `set` exits successfully without storing (the
    /// gsettings/dconf split-brain the read-back verify must catch).
    silent_fail_for: StdMutex<Option<String>>,
    fail_get: StdMutex<bool>,
    /// Makes `list-recursively` (the whole-settings load) fail.
    fail_list_recursively: StdMutex<bool>,
    /// Injected `ShellVersion` result; `None` mirrors a 50.x shell.
    shell_version: StdMutex<Option<Result<String, String>>>,
}

impl FakeRunner {
    fn with_values(entries: &[(&str, &str)]) -> Self {
        let runner = Self::default();
        for (key, value) in entries {
            runner
                .values
                .lock()
                .expect("fake lock")
                .insert((*key).to_owned(), (*value).to_owned());
        }
        runner
    }

    fn raw_for(&self, key: &str) -> String {
        if let Some(value) = self.values.lock().expect("fake lock").get(key) {
            return value.clone();
        }
        if key == DEBUG_LOGGING_KEY || key == FIRST_RUN_COMPLETED_KEY {
            return "false".to_owned();
        }
        if key == TOP_BAR_PAGER_KEY
            || key == REPLACE_ACTIVITIES_BUTTON_KEY
            || key == PER_DISPLAY_WORKSPACES_KEY
        {
            // Mirror the schema defaults (pinned against the XML in
            // `schema_xml_matches_catalog_and_owned_declarations`).
            // Per-display defaults on (GNOME 50+ owned workspaces);
            // tests modelling the native / opted-out state set it
            // explicitly instead of relying on this default.
            return "true".to_owned();
        }
        for field in catalog::ALL_FIELDS {
            if gsettings_key_for_field(field.id).as_deref() == Some(key) {
                return format_value(&catalog_default_value(field));
            }
        }
        "false".to_owned()
    }
}

impl CommandRunner for FakeRunner {
    fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        let joined: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        if joined.iter().any(|a| a == "list-keys") {
            let mut out = String::new();
            for key in owned_keys() {
                out.push_str(&key);
                out.push('\n');
            }
            return Ok(CommandOutput {
                success: true,
                stdout: out,
                stderr: String::new(),
            });
        }
        if joined.iter().any(|a| a == "list-recursively") {
            if *self.fail_list_recursively.lock().expect("fake lock") {
                return Ok(CommandOutput {
                    success: false,
                    stdout: String::new(),
                    stderr: "injected list-recursively failure".to_owned(),
                });
            }
            let mut out = String::new();
            for key in owned_keys() {
                out.push_str(&format!("{GNOME_SCHEMA_ID} {key} {}\n", self.raw_for(&key)));
            }
            // Non-owned lines the parser must drop: a shortcut strv in
            // our own schema and a foreign schema entirely.
            out.push_str(&format!(
                "{GNOME_SCHEMA_ID} shortcuts-toggle ['<Primary><Alt>t']\n"
            ));
            out.push_str("org.gnome.mutter dynamic-workspaces false\n");
            return Ok(CommandOutput {
                success: true,
                stdout: out,
                stderr: String::new(),
            });
        }
        if joined.iter().any(|a| a == "get") {
            if *self.fail_get.lock().expect("fake lock") {
                return Ok(CommandOutput {
                    success: false,
                    stdout: String::new(),
                    stderr: "injected get failure".to_owned(),
                });
            }
            let key = joined.last().expect("key").clone();
            return Ok(CommandOutput {
                success: true,
                stdout: format!("{}\n", self.raw_for(&key)),
                stderr: String::new(),
            });
        }
        if joined.iter().any(|a| a == "set") {
            let key = joined[joined.len() - 2].clone();
            let value = joined.last().expect("value").clone();
            self.set_calls.lock().expect("fake lock").push(key.clone());
            if self.silent_fail_for.lock().expect("fake lock").as_deref() == Some(key.as_str()) {
                // Exit success, store nothing: read-back must refuse.
                return Ok(CommandOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
            self.values.lock().expect("fake lock").insert(key, value);
            return Ok(CommandOutput {
                success: true,
                stdout: String::new(),
                stderr: String::new(),
            });
        }
        if joined.iter().any(|a| a == "reset") {
            let key = joined.last().expect("key").clone();
            self.values.lock().expect("fake lock").remove(&key);
            return Ok(CommandOutput {
                success: true,
                stdout: String::new(),
                stderr: String::new(),
            });
        }
        Ok(CommandOutput {
            success: true,
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

struct FakeShellVersionProvider(Arc<FakeRunner>);

impl ShellVersionProvider for FakeShellVersionProvider {
    fn shell_version(&self) -> Result<String, String> {
        match self.0.shell_version.lock().expect("fake lock").clone() {
            Some(result) => result,
            None => Ok("50.0".to_owned()),
        }
    }
}

/// Provider whose answer changes between calls (last answer repeats),
/// so a render reading the version twice can disagree with itself.
struct SequenceShellVersionProvider {
    results: Vec<Result<String, String>>,
    calls: StdMutex<usize>,
}

impl ShellVersionProvider for SequenceShellVersionProvider {
    fn shell_version(&self) -> Result<String, String> {
        let mut calls = self.calls.lock().expect("fake lock");
        let index = (*calls).min(self.results.len().saturating_sub(1));
        *calls += 1;
        self.results[index].clone()
    }
}

fn fake_backend(fake: Arc<FakeRunner>) -> GnomeSettingsBackend {
    fake_backend_with_provider(
        Arc::clone(&fake),
        Arc::new(FakeShellVersionProvider(fake)) as Arc<dyn ShellVersionProvider>,
    )
}

fn fake_backend_with_provider(
    fake: Arc<FakeRunner>,
    provider: Arc<dyn ShellVersionProvider>,
) -> GnomeSettingsBackend {
    let store = GnomeSettingsStore::with_runner(
        fake,
        "gsettings",
        SchemaLocation::Dir(PathBuf::from("/fake/schemas")),
    );
    GnomeSettingsBackend::with_parts_and_shell_version(
        store,
        GnomeEnv::default(),
        Arc::new(OfflineControl),
        provider,
    )
    .expect("fake backend constructs")
}

#[test]
fn schema_resolution_requires_every_supported_key() {
    // A candidate whose compiled schema lacks supported keys (an
    // older extension build) must not shadow a later candidate, and
    // the system-default tail goes through the same key probe.
    struct KeysStub;
    impl CommandRunner for KeysStub {
        fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
            let joined: Vec<&str> = args.to_vec();
            if !joined.iter().any(|a| a == &"list-keys") {
                return Ok(CommandOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
            if joined.iter().any(|a| a.contains("stale-ext")) {
                // Compiled but missing a supported key.
                let stdout = owned_keys()
                    .into_iter()
                    .filter(|key| key != "border-width")
                    .collect::<Vec<_>>()
                    .join("\n");
                return Ok(CommandOutput {
                    success: true,
                    stdout,
                    stderr: String::new(),
                });
            }
            if !joined.iter().any(|a| a == &"--schemadir") {
                // System default without our schema.
                return Ok(CommandOutput {
                    success: false,
                    stdout: String::new(),
                    stderr: "No such schema".to_owned(),
                });
            }
            Ok(CommandOutput {
                success: true,
                stdout: owned_keys().join("\n"),
                stderr: String::new(),
            })
        }
    }
    let stub = KeysStub;
    let tmp = tempfile::tempdir().expect("tempdir");
    let stale = tmp.path().join("stale-ext").join("schemas");
    let good = tmp.path().join("good-ext").join("schemas");
    let env = GnomeEnv {
        schemadir_override: Some(stale.clone()),
        extension_schemas_dir: Some(good.clone()),
        ..GnomeEnv::default()
    };
    assert_eq!(
        resolve_schema_location(&env, &stub, "gsettings").expect("resolves"),
        SchemaLocation::Dir(good)
    );

    let env2 = GnomeEnv {
        schemadir_override: Some(stale),
        ..GnomeEnv::default()
    };
    let err = resolve_schema_location(&env2, &stub, "gsettings").expect_err("fails closed");
    assert!(matches!(err, GnomeSettingsError::SchemaMissing { .. }));
}

#[test]
fn gated_schema_resolution_checks_before_each_probe() {
    struct CountingRunner {
        runs: std::sync::atomic::AtomicU64,
    }
    impl CommandRunner for CountingRunner {
        fn run(&self, _program: &str, _args: &[&str]) -> Result<CommandOutput, String> {
            self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: "No such schema".to_owned(),
            })
        }
    }
    let runner = CountingRunner {
        runs: std::sync::atomic::AtomicU64::new(0),
    };
    let env = GnomeEnv {
        schemadir_override: Some(PathBuf::from("/fake/stale")),
        ..GnomeEnv::default()
    };
    // Already superseded: no candidate probe runs at all.
    let refused = resolve_schema_location_gated(&env, &runner, "gsettings", &|| false);
    assert!(matches!(refused, Err(ResolveFailure::GateClosed)));
    assert_eq!(
        runner.runs.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "stale gate must not probe any schema candidate"
    );

    // Cancellation is keyed to the probe event, not a check
    // count: once the first candidate has been probed, the
    // gate closes before the next candidate (system default).
    let gate = || runner.runs.load(std::sync::atomic::Ordering::SeqCst) == 0;
    let refused = resolve_schema_location_gated(&env, &runner, "gsettings", &gate);
    assert!(matches!(refused, Err(ResolveFailure::GateClosed)));
    assert_eq!(
        runner.runs.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "only the admitted candidate may be probed"
    );
}

#[test]
fn combined_resolution_reads_payload_from_candidate_snapshots() {
    // One `list-recursively` per candidate both proves the supported
    // keys and carries the payload: the stale candidate (missing a
    // supported key) is skipped, the good candidate's payload is
    // extracted, and no `list-keys` probe or payload `get` runs.
    struct Stub {
        calls: Mutex<Vec<String>>,
    }
    impl CommandRunner for Stub {
        fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
            let joined: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
            self.calls.lock().expect("calls").push(joined.join(" "));
            let dir = joined.join(" ");
            let supported: Vec<String> = if dir.contains("stale-ext") {
                owned_keys()
                    .into_iter()
                    .filter(|key| key != "border-width")
                    .collect()
            } else {
                owned_keys()
            };
            let mut stdout = supported
                .iter()
                .map(|key| format!("{GNOME_SCHEMA_ID} {key} false"))
                .collect::<Vec<_>>()
                .join("\n");
            stdout.push_str(&format!(
                "\n{GNOME_SCHEMA_ID} shortcut-backend-state 'saved-payload'\n"
            ));
            // Wrong-schema payload lines must not be picked up.
            stdout.push_str("org.other shortcut-backend-state 'nope'\n");
            Ok(CommandOutput {
                success: true,
                stdout,
                stderr: String::new(),
            })
        }
    }
    let stub = Stub {
        calls: Mutex::new(Vec::new()),
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let stale = tmp.path().join("stale-ext").join("schemas");
    let good = tmp.path().join("good-ext").join("schemas");
    let env = GnomeEnv {
        schemadir_override: Some(stale),
        extension_schemas_dir: Some(good.clone()),
        ..GnomeEnv::default()
    };
    let (location, payload) = resolve_schema_location_with_payload_gated(
        &env,
        &stub,
        "gsettings",
        &|| true,
        "shortcut-backend-state",
    )
    .expect("combined resolution resolves");
    assert_eq!(location, SchemaLocation::Dir(good));
    assert_eq!(payload, "saved-payload");
    let calls = stub.calls.lock().expect("calls").clone();
    assert_eq!(calls.len(), 2, "one snapshot per candidate: {calls:?}");
    assert!(
        calls.iter().all(|call| call.contains("list-recursively")),
        "no probe or payload get may run: {calls:?}"
    );
}

#[test]
fn combined_resolution_errors_on_malformed_payload_at_supported_candidate() {
    // Once a candidate proves supported, a malformed payload line is
    // an error there, not a reason to fall through to later candidates.
    struct Stub {
        calls: Mutex<Vec<String>>,
    }
    impl CommandRunner for Stub {
        fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
            let joined: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
            self.calls.lock().expect("calls").push(joined.join(" "));
            let mut stdout = owned_keys()
                .iter()
                .map(|key| format!("{GNOME_SCHEMA_ID} {key} false"))
                .collect::<Vec<_>>()
                .join("\n");
            stdout.push_str(&format!(
                "\n{GNOME_SCHEMA_ID} shortcut-backend-state true\n"
            ));
            Ok(CommandOutput {
                success: true,
                stdout,
                stderr: String::new(),
            })
        }
    }
    let stub = Stub {
        calls: Mutex::new(Vec::new()),
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let env = GnomeEnv {
        schemadir_override: Some(tmp.path().join("good-ext").join("schemas")),
        extension_schemas_dir: Some(tmp.path().join("later-ext").join("schemas")),
        ..GnomeEnv::default()
    };
    let refused = resolve_schema_location_with_payload_gated(
        &env,
        &stub,
        "gsettings",
        &|| true,
        "shortcut-backend-state",
    );
    assert!(
        matches!(
            refused,
            Err(ResolveFailure::PayloadInvalid(
                GnomeSettingsError::InvalidValue { .. }
            ))
        ),
        "got {refused:?}"
    );
    assert_eq!(
        stub.calls.lock().expect("calls").len(),
        1,
        "malformed payload must not fall through to the next candidate"
    );
}

#[test]
fn load_from_raw_gnome_radius_default_ten_and_saved_values_win() {
    // Missing raw key: the seed is the GNOME default 10, not the
    // shared catalog 6.
    let (settings, refusals) = load_from_raw(&BTreeMap::new());
    assert!(
        refusals.is_empty(),
        "empty raw is not a refusal: {refusals:?}"
    );
    assert_eq!(
        settings.get(catalog::FIELD_BORDER_RADIUS),
        Some(PortableValue::Float(10.0)),
        "missing radius falls back to the GNOME default"
    );
    // A saved value always wins over the seed.
    let mut raw = BTreeMap::new();
    raw.insert("border-radius".to_owned(), "4.0".to_owned());
    let (settings, _) = load_from_raw(&raw);
    assert_eq!(
        settings.get(catalog::FIELD_BORDER_RADIUS),
        Some(PortableValue::Float(4.0)),
        "saved radius is untouched"
    );
    // A refused raw value also falls back to the GNOME default.
    let mut raw = BTreeMap::new();
    raw.insert("border-radius".to_owned(), "not-a-number".to_owned());
    let (settings, refusals) = load_from_raw(&raw);
    assert_eq!(
        settings.get(catalog::FIELD_BORDER_RADIUS),
        Some(PortableValue::Float(10.0)),
        "refused radius falls back to the GNOME default"
    );
    assert!(
        refusals
            .iter()
            .any(|r| r.path == catalog::FIELD_BORDER_RADIUS),
        "refusal still recorded: {refusals:?}"
    );
}

#[test]
fn fake_round_trip_load_save_and_stale_refusal() {
    let fake = Arc::new(FakeRunner::with_values(&[
        ("gaps-inner", "8"),
        ("gaps-outer", "8"),
        ("focus-follows-cursor", "false"),
        // Hand-written float spelling: parsed comparison must treat
        // it as equal to the catalog 3.0 and not rewrite it.
        ("border-width", "3"),
        ("debug-logging", "false"),
        ("first-run-completed", "false"),
        ("shortcuts-toggle", "['<Super>t']"),
    ]));
    let backend = fake_backend(Arc::clone(&fake));
    let loaded = backend.load_portable().expect("load");
    assert_eq!(loaded.settings.get_int("gaps.inner"), Some(8));
    assert_eq!(loaded.settings.get_float("border.width"), Some(3.0));

    let mut draft = loaded.settings.ordinary_draft();
    draft.set_int("gaps.inner", 12).expect("set draft");
    let token = backend.save_ordinary(&loaded.token, &draft).expect("save");
    assert_ne!(token, loaded.token);
    let reloaded = backend.load_portable().expect("reload");
    assert_eq!(reloaded.settings.get_int("gaps.inner"), Some(12));
    assert_eq!(
        fake.set_calls.lock().expect("lock").as_slice(),
        ["gaps-inner".to_owned()],
        "only the changed key is written; 3 vs 3.0 does not rewrite"
    );
    assert_eq!(
        fake.values
            .lock()
            .expect("lock")
            .get("shortcuts-toggle")
            .map(String::as_str),
        Some("['<Super>t']"),
        "shortcut strvs survive the ordinary lane untouched"
    );

    let stale = backend
        .save_ordinary(&loaded.token, &draft)
        .expect_err("stale save refuses");
    assert!(stale.to_string().contains("changed after"));
}

#[test]
fn fake_three_page_round_trip_covers_tiling_workspaces_appearance() {
    // One portable field per canonical page that carries portable fields,
    // proved end to end through the fake GSettings runner: load, one bulk
    // ordinary save, reload, and a typed stale refusal.
    let page_of = |field_id: &str| {
        catalog::find_section(catalog::find_field(field_id).expect("field").section)
            .expect("section")
            .page
    };
    assert_eq!(
        page_of("gaps.inner"),
        tiler_core::settings_catalog::SettingsPageId::Tiling
    );
    assert_eq!(
        page_of("workspace.default-tiled"),
        tiler_core::settings_catalog::SettingsPageId::Workspaces
    );
    assert_eq!(
        page_of("border.width"),
        tiler_core::settings_catalog::SettingsPageId::Appearance
    );

    let fake = Arc::new(FakeRunner::default());
    let backend = fake_backend(Arc::clone(&fake));
    let loaded = backend.load_portable().expect("load");
    assert_eq!(loaded.settings.get_int("gaps.inner"), Some(8));
    assert_eq!(
        loaded.settings.get_bool("workspace.default-tiled"),
        Some(true)
    );
    assert_eq!(loaded.settings.get_float("border.width"), Some(3.0));

    let mut draft = loaded.settings.ordinary_draft();
    draft.set_int("gaps.inner", 12).expect("tiling edit");
    draft
        .set_bool("workspace.default-tiled", false)
        .expect("workspaces edit");
    draft
        .set_float("border.width", 4.5)
        .expect("appearance edit");
    let token = backend
        .save_ordinary(&loaded.token, &draft)
        .expect("three-page save");
    assert_ne!(token, loaded.token);

    let reloaded = backend.load_portable().expect("reload");
    assert_eq!(reloaded.token, token);
    assert_eq!(reloaded.settings.get_int("gaps.inner"), Some(12));
    assert_eq!(
        reloaded.settings.get_bool("workspace.default-tiled"),
        Some(false)
    );
    assert_eq!(reloaded.settings.get_float("border.width"), Some(4.5));

    let mut set_keys = fake.set_calls.lock().expect("lock").clone();
    set_keys.sort();
    assert_eq!(
        set_keys,
        vec![
            "border-width".to_owned(),
            "gaps-inner".to_owned(),
            "workspace-default-tiled".to_owned(),
        ],
        "only the three changed keys are written, one per page"
    );

    let stale = backend
        .save_ordinary(&loaded.token, &draft)
        .expect_err("stale three-page save refuses");
    assert!(
        matches!(
            stale.downcast_ref::<GnomeSettingsError>(),
            Some(GnomeSettingsError::StaleRevision)
        ),
        "typed stale revision for UI classification: {stale}"
    );
}

#[test]
fn debug_toggle_writes_key_and_invalid_field_refuses() {
    let fake = Arc::new(FakeRunner::default());
    let backend = fake_backend(Arc::clone(&fake));
    backend
        .set_platform_field("debug-logging", PlatformFieldValue::Toggle(true))
        .expect("debug on");
    assert_eq!(
        fake.values.lock().expect("lock").get("debug-logging"),
        Some(&"true".to_owned())
    );
    // Ordinary fields refuse here: they belong to the bulk lane.
    for refused in ["bogus", "focus-follows-cursor"] {
        let err = backend
            .set_platform_field(refused, PlatformFieldValue::Toggle(true))
            .expect_err("refuses");
        assert!(err.to_string().contains(refused), "{refused}: {err}");
    }
}

#[test]
fn silent_set_failure_is_caught_by_read_back() {
    let fake = Arc::new(FakeRunner::default());
    *fake.silent_fail_for.lock().expect("lock") = Some("debug-logging".to_owned());
    let backend = fake_backend(Arc::clone(&fake));
    let err = backend
        .set_platform_field("debug-logging", PlatformFieldValue::Toggle(true))
        .expect_err("unverified write refuses");
    assert!(err.to_string().contains("did not take"), "{err}");
}

#[test]
fn fake_partial_write_failure_persists_earlier_keys_and_refuses() {
    // A bulk ordinary save writes keys one by one in catalog order
    // (gaps.inner before border.width). Forcing the later key to fail
    // its read-back verification must fail the whole save, while the
    // earlier key stays persisted: callers must reread, never assume
    // the draft was rejected wholesale.
    let fake = Arc::new(FakeRunner::default());
    *fake.silent_fail_for.lock().expect("lock") = Some("border-width".to_owned());
    let backend = fake_backend(Arc::clone(&fake));
    let loaded = backend.load_portable().expect("load");

    let mut draft = loaded.settings.ordinary_draft();
    draft.set_int("gaps.inner", 12).expect("tiling edit");
    draft
        .set_float("border.width", 4.5)
        .expect("appearance edit");
    let err = backend
        .save_ordinary(&loaded.token, &draft)
        .expect_err("partial write refuses");
    assert!(err.to_string().contains("did not take"), "{err}");

    assert_eq!(
        fake.values.lock().expect("lock").get("gaps-inner"),
        Some(&"12".to_owned()),
        "earlier key persisted before the failure"
    );
    assert_eq!(
        fake.values.lock().expect("lock").get("border-width"),
        None,
        "failed key never stored"
    );
    let reloaded = backend.load_portable().expect("reload after partial write");
    assert_eq!(reloaded.settings.get_int("gaps.inner"), Some(12));
    assert_eq!(reloaded.settings.get_float("border.width"), Some(3.0));

    // The partial write moved the snapshot, so the original token is
    // now stale: a blind retry under it refuses typed.
    let stale = backend
        .save_ordinary(&loaded.token, &draft)
        .expect_err("stale retry refuses");
    assert!(
        matches!(
            stale.downcast_ref::<GnomeSettingsError>(),
            Some(GnomeSettingsError::StaleRevision)
        ),
        "typed stale revision: {stale}"
    );
}

#[test]
fn first_run_fails_closed_without_a_working_store() {
    let fake = Arc::new(FakeRunner::default());
    let backend = fake_backend(Arc::clone(&fake));
    *fake.fail_get.lock().expect("lock") = true;
    assert!(backend.first_run_completed().is_err());
    assert!(backend.set_first_run_completed(true).is_err());
}

#[test]
fn system_debug_field_is_unavailable_when_the_read_fails() {
    let fake = Arc::new(FakeRunner::default());
    let backend = fake_backend(Arc::clone(&fake));
    // Stored value reads back honestly when the store works.
    assert_eq!(
        backend.debug_logging_enabled().expect("debug read"),
        Some(false)
    );
    let sections = backend.platform_sections(catalog::SettingsPageId::System);
    let field = &sections[0].fields[0];
    assert_eq!(field.id, "debug-logging");
    assert_eq!(field.kind, PlatformFieldKind::Toggle { value: false });
    // The pager toggles follow the same descriptor: schema default on,
    // honest stored value when readable.
    let pager = &sections[0].fields[1];
    assert_eq!(pager.id, TOP_BAR_PAGER_FIELD_ID);
    assert_eq!(pager.label, "Top-bar pager");
    assert_eq!(pager.kind, PlatformFieldKind::Toggle { value: true });
    let replace = &sections[0].fields[2];
    assert_eq!(replace.id, REPLACE_ACTIVITIES_BUTTON_FIELD_ID);
    assert_eq!(replace.label, "Replace Activities button");
    assert_eq!(replace.kind, PlatformFieldKind::Toggle { value: true });
    // A failed read is Unavailable, never a fabricated off.
    *fake.fail_get.lock().expect("lock") = true;
    assert!(backend.debug_logging_enabled().is_err());
    let sections = backend.platform_sections(catalog::SettingsPageId::System);
    let field = &sections[0].fields[0];
    assert_eq!(
        field.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "Unavailable".to_owned(),
            severity: HealthSeverity::Advisory,
        },
        "a failed debug read must not present as off"
    );
    for field in &sections[0].fields[1..] {
        assert_eq!(
            field.kind,
            PlatformFieldKind::ReadOnlyStatus {
                badge: "Unavailable".to_owned(),
                severity: HealthSeverity::Advisory,
            },
            "a failed pager read must not present as off: {}",
            field.id
        );
    }
}

#[test]
fn pager_toggles_persist_both_ways_and_join_the_revision() {
    let fake = Arc::new(FakeRunner::default());
    let backend = fake_backend(Arc::clone(&fake));
    let loaded = backend.load_portable().expect("load");

    // Both values verify through the fake host store, for each field.
    for (id, key) in [
        (TOP_BAR_PAGER_FIELD_ID, TOP_BAR_PAGER_KEY),
        (
            REPLACE_ACTIVITIES_BUTTON_FIELD_ID,
            REPLACE_ACTIVITIES_BUTTON_KEY,
        ),
    ] {
        backend
            .set_platform_field(id, PlatformFieldValue::Toggle(false))
            .expect("pager off writes and verifies");
        assert_eq!(
            fake.values.lock().expect("lock").get(key),
            Some(&"false".to_owned()),
            "{key} stores false"
        );
        backend
            .set_platform_field(id, PlatformFieldValue::Toggle(true))
            .expect("pager on writes and verifies");
        assert_eq!(
            fake.values.lock().expect("lock").get(key),
            Some(&"true".to_owned()),
            "{key} stores true"
        );
    }
    // Non-boolean values refuse with the field named.
    let err = backend
        .set_platform_field(
            TOP_BAR_PAGER_FIELD_ID,
            PlatformFieldValue::Select("on".to_owned()),
        )
        .expect_err("select refuses for a boolean toggle");
    assert!(err.to_string().contains(TOP_BAR_PAGER_FIELD_ID), "{err}");

    // A pager write moves the revision digest: the pre-write token
    // cannot save ordinary settings any more.
    backend
        .set_platform_field(TOP_BAR_PAGER_FIELD_ID, PlatformFieldValue::Toggle(false))
        .expect("pager off");
    let stale = backend
        .save_ordinary(&loaded.token, &loaded.settings.ordinary_draft())
        .expect_err("stale save after a pager write refuses");
    assert!(
        matches!(
            stale.downcast_ref::<GnomeSettingsError>(),
            Some(GnomeSettingsError::StaleRevision)
        ),
        "typed stale revision: {stale}"
    );
    // An external change to the other pager key moves it too.
    let reloaded = backend.load_portable().expect("reload");
    fake.values
        .lock()
        .expect("lock")
        .insert(REPLACE_ACTIVITIES_BUTTON_KEY.to_owned(), "false".to_owned());
    let stale = backend
        .save_ordinary(&reloaded.token, &reloaded.settings.ordinary_draft())
        .expect_err("stale save after an external pager change refuses");
    assert!(
        matches!(
            stale.downcast_ref::<GnomeSettingsError>(),
            Some(GnomeSettingsError::StaleRevision)
        ),
        "typed stale revision: {stale}"
    );

    // The preview lane binds the pager key the same way as debug.
    backend
        .set_platform_field(TOP_BAR_PAGER_FIELD_ID, PlatformFieldValue::Toggle(true))
        .expect("pager back on");
    let plan = backend
        .plan_platform_field(TOP_BAR_PAGER_FIELD_ID, PlatformFieldValue::Toggle(false))
        .expect("plan pager off");
    assert_eq!(plan.field_id, TOP_BAR_PAGER_FIELD_ID);
    assert_eq!(plan.changes[0].label, TOP_BAR_PAGER_KEY);
    assert_eq!(plan.changes[0].before, "true");
    assert_eq!(plan.changes[0].after, "false");
    let summary = backend
        .execute_platform_field(&plan)
        .expect("execute pager off");
    assert_eq!(summary, "top-bar-pager set to false");
    assert_eq!(
        fake.values.lock().expect("lock").get(TOP_BAR_PAGER_KEY),
        Some(&"false".to_owned())
    );
    // The same plan is spent: executing it again writes nothing.
    let err = backend
        .execute_platform_field(&plan)
        .expect_err("spent plan refuses");
    assert!(
        matches!(
            err.downcast_ref::<GnomeSettingsError>(),
            Some(GnomeSettingsError::StaleRevision)
        ),
        "typed stale plan: {err}"
    );

    // A silent set failure is caught by the read-back verify.
    *fake.silent_fail_for.lock().expect("lock") = Some(TOP_BAR_PAGER_KEY.to_owned());
    let err = backend
        .set_platform_field(TOP_BAR_PAGER_FIELD_ID, PlatformFieldValue::Toggle(true))
        .expect_err("unverified pager write refuses");
    assert!(err.to_string().contains("did not take"), "{err}");

    // Monitor ownership covers both keys (external-change path).
    let owned = owned_keys();
    assert!(monitor_line_is_owned("top-bar-pager: false", &owned));
    assert!(monitor_line_is_owned(
        "replace-activities-button: true",
        &owned
    ));
}

#[test]
fn pager_keys_reset_to_defaults_with_the_backup_snapshot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fake = Arc::new(FakeRunner::default());
    let store = GnomeSettingsStore::with_runner(
        fake,
        "gsettings",
        SchemaLocation::Dir(PathBuf::from("/fake/schemas")),
    );
    let env = GnomeEnv {
        config_dir: Some(dir.path().join("omnitiler")),
        ..GnomeEnv::default()
    };
    let backend = GnomeSettingsBackend::with_parts(store, env, Arc::new(OfflineControl))
        .expect("fake backend constructs");
    backend
        .set_platform_field(TOP_BAR_PAGER_FIELD_ID, PlatformFieldValue::Toggle(false))
        .expect("pager off");
    backend
        .set_platform_field(
            REPLACE_ACTIVITIES_BUTTON_FIELD_ID,
            PlatformFieldValue::Toggle(false),
        )
        .expect("replace off");

    let loaded = backend.backup_and_reset().expect("reset");
    let backup = loaded.backup_path.expect("backup path");
    let text = fs::read_to_string(&backup).expect("backup reads");
    assert!(
        text.contains("top-bar-pager=false"),
        "backup snapshot keeps the pager value:\n{text}"
    );
    assert!(
        text.contains("replace-activities-button=false"),
        "backup snapshot keeps the replace value:\n{text}"
    );
    let sections = backend.platform_sections(catalog::SettingsPageId::System);
    assert_eq!(
        sections[0].fields[1].kind,
        PlatformFieldKind::Toggle { value: true },
        "reset restores the top-bar pager schema default"
    );
    assert_eq!(
        sections[0].fields[2].kind,
        PlatformFieldKind::Toggle { value: true },
        "reset restores the replace-activities schema default"
    );
}

#[test]
fn export_still_builds_and_writes_when_settings_load_fails() {
    let fake = Arc::new(FakeRunner::default());
    let backend = fake_backend(Arc::clone(&fake));
    *fake.fail_list_recursively.lock().expect("lock") = true;
    assert!(backend.load_portable().is_err());
    // The read-only export must remain usable: settings entry omitted,
    // archive still built and written, byte size from the write. The
    // inner seam takes explicit fake sources: no real journalctl, no
    // real-default log directory, and no control client (the fake
    // backend's own control is offline anyway).
    let dir = tempfile::tempdir().expect("tempdir");
    let log_fixture = tempfile::tempdir().expect("log fixture");
    let built = crate::diagnostics::collector::build_gnome_export_inner(
        Some(&backend),
        None,
        false,
        "0.0.0-test",
        None,
        None,
        Some(log_fixture.path().to_path_buf()),
    )
    .expect("export builds despite failed settings load");
    assert!(
        built.preview_settings.is_none(),
        "failed settings load omits the settings preview"
    );
    let destination = dir.path().join("omnitiler-diagnostics-test.zip");
    let report = crate::diagnostics::write_built_archive(&built, &destination)
        .expect("archive writes despite failed settings load");
    assert_eq!(report.bytes, built.bytes.len() as u64);
    assert_eq!(
        report.bytes,
        std::fs::metadata(&destination)
            .expect("written archive")
            .len()
    );
    assert_eq!(std::fs::read(&destination).unwrap(), built.bytes);
}

#[test]
fn reset_without_config_dir_refuses_instead_of_using_cwd() {
    let backend = fake_backend(Arc::new(FakeRunner::default()));
    let err = backend.backup_and_reset().expect_err("no config dir");
    assert!(err.to_string().contains("config directory"), "{err}");
}

#[test]
fn monitor_line_recognises_authentic_glib_format_only() {
    let owned = owned_keys();
    // gsettings-tool.c prints `<key>: <gvariant>` per change.
    assert!(monitor_line_is_owned("debug-logging: true", &owned));
    assert!(monitor_line_is_owned("border-width: 3.0", &owned));
    // `changed::` is a Gio signal name, never monitor output.
    assert!(!monitor_line_is_owned("changed::debug-logging", &owned));
    assert!(!monitor_line_is_owned(
        "changed: debug-logging: true",
        &owned
    ));
    assert!(!monitor_line_is_owned(
        "shortcuts-toggle: ['<Primary><Alt>t']",
        &owned
    ));
    assert!(!monitor_line_is_owned("debug-logging true", &owned));
}

#[test]
fn extension_info_dictionary_decodes_path() {
    use zbus::zvariant::{OwnedValue, Value};
    let info: HashMap<String, OwnedValue> = [(
        "path".to_owned(),
        OwnedValue::try_from(Value::from("/tmp/ext/omnitiler@omnitiler.com")).expect("owned value"),
    )]
    .into_iter()
    .collect();
    assert_eq!(
        extension_path_from_info(&info),
        Some(PathBuf::from("/tmp/ext/omnitiler@omnitiler.com"))
    );
    let empty: HashMap<String, OwnedValue> = [(
        "state".to_owned(),
        OwnedValue::try_from(Value::from(2_i32)).expect("owned value"),
    )]
    .into_iter()
    .collect();
    assert_eq!(extension_path_from_info(&empty), None);
}

#[cfg(unix)]
#[test]
fn reset_backup_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().expect("tempdir");
    let dir = tmp.path().join("omnitiler");
    let mut raw = BTreeMap::new();
    raw.insert("debug-logging".to_owned(), "false".to_owned());
    let path = write_backup(&raw, &dir).expect("backup");
    assert_eq!(
        fs::metadata(&path).expect("meta").permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&dir).expect("meta").permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn plan_execute_platform_field_is_stale_safe() {
    let fake = Arc::new(FakeRunner::with_values(&[("debug-logging", "false")]));
    let backend = fake_backend(Arc::clone(&fake));
    let plan = backend
        .plan_platform_field("debug-logging", PlatformFieldValue::Toggle(true))
        .expect("plan");
    assert!(
        plan.token.0.contains("false->true"),
        "token binds observed state and proposal: {}",
        plan.token.0
    );
    fake.values
        .lock()
        .expect("lock")
        .insert("debug-logging".to_owned(), "true".to_owned());
    let err = backend
        .execute_platform_field(&plan)
        .expect_err("stale plan refuses");
    assert!(err.to_string().contains("changed after"));

    // Happy path on a fresh fake: execute writes and verifies.
    let fake2 = Arc::new(FakeRunner::with_values(&[("debug-logging", "false")]));
    let backend2 = fake_backend(Arc::clone(&fake2));
    let plan2 = backend2
        .plan_platform_field("debug-logging", PlatformFieldValue::Toggle(true))
        .expect("plan2");
    backend2.execute_platform_field(&plan2).expect("execute");
    assert_eq!(
        fake2.values.lock().expect("lock").get("debug-logging"),
        Some(&"true".to_owned())
    );
}

#[test]
fn schema_xml_matches_catalog_and_owned_declarations() {
    // Drift pin: every GSchema key is declared exactly once by the
    // authoritative Rust tables (catalog fields, the two host-only
    // keys, the GNOME-supported shortcut actions, and the shortcut
    // backend state key), with matching GVariant type, default, and
    // range. Shortcut `as` defaults are owned by the extension
    // binder (gnome/src/shortcuts.ts), so only their presence and
    // type are pinned here.
    struct XmlKey {
        name: String,
        ty: String,
        default: Option<String>,
        range: Option<(String, String)>,
    }
    fn attr(segment: &str, name: &str) -> String {
        let marker = format!("{name}=\"");
        let start = segment
            .find(&marker)
            .unwrap_or_else(|| panic!("attribute {name} in {segment:?}"))
            + marker.len();
        let rest = &segment[start..];
        rest[..rest.find('"').expect("closing quote")].to_owned()
    }
    let xml = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../gnome/schemas/org.gnome.shell.extensions.omnitiler.gschema.xml"),
    )
    .expect("schema xml");
    let mut keys = Vec::new();
    let mut rest = xml.as_str();
    while let Some(start) = rest.find("<key name=\"") {
        let segment = &rest[start..];
        let end = segment.find("</key>").expect("key close");
        let body = &segment[..end];
        let default = body.find("<default>").map(|open| {
            let after = &body[open + "<default>".len()..];
            after[..after.find("</default>").expect("default close")].to_owned()
        });
        let range = body.find("<range ").map(|open| {
            let tag = &body[open..];
            let tag = &tag[..tag.find("/>").expect("range close") + 2];
            (attr(tag, "min"), attr(tag, "max"))
        });
        keys.push(XmlKey {
            name: attr(body, "name"),
            ty: attr(body, "type"),
            default,
            range,
        });
        rest = &segment[end + "</key>".len()..];
    }
    let by_name: BTreeMap<&str, &XmlKey> =
        keys.iter().map(|key| (key.name.as_str(), key)).collect();
    assert_eq!(by_name.len(), keys.len(), "schema keys are unique");

    let mut expected: Vec<String> = Vec::new();
    for field in catalog::ALL_FIELDS {
        let key = gsettings_key_for_field(field.id).expect("key");
        expected.push(key.clone().into_owned());
        let entry = by_name
            .get(key.as_ref())
            .unwrap_or_else(|| panic!("schema missing key {key}"));
        let expected_type = match field.field_type {
            FieldType::Bool => "b",
            FieldType::Int => "i",
            FieldType::Float => "d",
            FieldType::Enum | FieldType::ColorRgb | FieldType::ColorArgb => "s",
        };
        assert_eq!(entry.ty, expected_type, "type drift for {key}");
        let default = entry
            .default
            .as_deref()
            .unwrap_or_else(|| panic!("default drift for {key}: missing"));
        let matches = match catalog_default_value(field) {
            PortableValue::Bool(value) => default == if value { "true" } else { "false" },
            PortableValue::Int(value) => default.parse::<i64>() == Ok(i64::from(value)),
            PortableValue::Float(value) => default.parse::<f64>() == Ok(value),
            PortableValue::Text(value) => default == format!("'{value}'"),
        };
        assert!(matches, "default drift for {key}: schema {default:?}");
        let expected_range = match (field.min_int, field.max_int) {
            (Some(min), Some(max)) => Some((f64::from(min), f64::from(max))),
            _ => match (field.min_float, field.max_float) {
                (Some(min), Some(max)) => Some((min, max)),
                _ => None,
            },
        };
        match (&entry.range, expected_range) {
            (Some((min, max)), Some((want_min, want_max))) => {
                assert_eq!(
                    min.parse::<f64>(),
                    Ok(want_min),
                    "range min drift for {key}"
                );
                assert_eq!(
                    max.parse::<f64>(),
                    Ok(want_max),
                    "range max drift for {key}"
                );
            }
            (None, None) => {}
            (range, want) => panic!("range drift for {key}: schema {range:?} catalog {want:?}"),
        }
    }
    for (host_key, default) in [
        (DEBUG_LOGGING_KEY, "false"),
        (FIRST_RUN_COMPLETED_KEY, "false"),
        (TOP_BAR_PAGER_KEY, "true"),
        (REPLACE_ACTIVITIES_BUTTON_KEY, "true"),
        (PER_DISPLAY_WORKSPACES_KEY, "true"),
    ] {
        expected.push(host_key.to_owned());
        let entry = by_name
            .get(host_key)
            .unwrap_or_else(|| panic!("schema missing key {host_key}"));
        assert_eq!(entry.ty, "b", "type drift for {host_key}");
        assert_eq!(
            entry.default.as_deref(),
            Some(default),
            "default drift for {host_key}"
        );
        assert!(entry.range.is_none(), "range drift for {host_key}");
    }
    for action in HostPlatform::Gnome.capabilities().supported_actions {
        let key = shortcut_backend::own_shortcut_key(action);
        assert!(key.starts_with("omnitiler-"), "own shortcut key {key}");
        expected.push(key.clone());
        let entry = by_name
            .get(key.as_str())
            .unwrap_or_else(|| panic!("schema missing shortcut key {key}"));
        assert_eq!(
            entry.ty,
            "as",
            "type drift for shortcut {}",
            action.as_str()
        );
        assert!(
            entry.default.is_some(),
            "shortcut {} carries a default",
            action.as_str()
        );
        assert!(
            entry.range.is_none(),
            "range drift for shortcut {}",
            action.as_str()
        );
    }
    let state_key = shortcut_backend::SHORTCUT_BACKEND_STATE_KEY;
    expected.push(state_key.to_owned());
    let entry = by_name
        .get(state_key)
        .unwrap_or_else(|| panic!("schema missing key {state_key}"));
    assert_eq!(entry.ty, "s", "type drift for {state_key}");
    assert_eq!(
        entry.default.as_deref(),
        Some("''"),
        "default drift for {state_key}"
    );
    assert!(entry.range.is_none(), "range drift for {state_key}");

    expected.sort();
    let actual: Vec<String> = by_name.keys().map(|key| (*key).to_owned()).collect();
    assert_eq!(actual, expected, "schema key set drift (both directions)");
}

#[test]
fn own_shortcut_keys_never_collide_with_stock_keybindings() {
    // D2 guard: Mutter's keybinding table is process-wide and keyed
    // by the addKeybinding name, so no own `as` key may equal a
    // stock keybinding key. The omnitiler- prefix assertion is
    // hermetic; the stock cross-check runs only when stock schema
    // XML is installed (XDG_DATA_DIRS / /usr/share), else it skips.
    let mut own: BTreeSet<String> = BTreeSet::new();
    for action in HostPlatform::Gnome.capabilities().supported_actions {
        let key = shortcut_backend::own_shortcut_key(action);
        assert!(key.starts_with("omnitiler-"), "own shortcut key {key}");
        own.insert(key);
    }
    const STOCK: [&str; 5] = [
        "org.gnome.desktop.wm.keybindings",
        "org.gnome.mutter.keybindings",
        "org.gnome.mutter.wayland.keybindings",
        "org.gnome.shell.keybindings",
        "org.gnome.settings-daemon.plugins.media-keys",
    ];
    let mut dirs = vec![PathBuf::from("/usr/share/glib-2.0/schemas")];
    if let Ok(xdg) = std::env::var("XDG_DATA_DIRS") {
        for base in xdg.split(':') {
            if base.is_empty() {
                continue;
            }
            let root = Path::new(base);
            dirs.push(root.join("glib-2.0/schemas"));
            if let Ok(entries) = fs::read_dir(root.join("gsettings-schemas")) {
                for entry in entries.flatten() {
                    dirs.push(entry.path().join("glib-2.0/schemas"));
                }
            }
        }
    }
    let mut stock_keys: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("xml") {
                continue;
            }
            let Ok(xml) = fs::read_to_string(&path) else {
                continue;
            };
            for line in xml.lines() {
                if line.contains("<schema ") {
                    if let Some(start) = line.find("id=\"") {
                        let rest = &line[start + 4..];
                        if let Some(end) = rest.find('"') {
                            current = Some(rest[..end].to_owned());
                        }
                    }
                } else if line.contains("</schema>") {
                    current = None;
                } else if let Some(id) = &current
                    && STOCK.contains(&id.as_str())
                    && let Some(start) = line.find("<key name=\"")
                {
                    let rest = &line[start + "<key name=\"".len()..];
                    if let Some(end) = rest.find('"') {
                        stock_keys
                            .entry(id.clone())
                            .or_default()
                            .insert(rest[..end].to_owned());
                    }
                }
            }
        }
    }
    if stock_keys.is_empty() {
        return;
    }
    for (schema, keys) in &stock_keys {
        if let Some(key) = keys.intersection(&own).next() {
            panic!("own shortcut key {key} collides with stock {schema}");
        }
    }
}

#[test]
fn key_mapping_covers_catalog() {
    for field in catalog::ALL_FIELDS {
        let key = gsettings_key_for_field(field.id).expect("key");
        assert_eq!(field_id_for_gsettings_key(&key), Some(field.id));
    }
}

/// Manual interoperability proof against a private fixture: compile
/// the repo schema into a temp schemadir, then run with
/// `OMNITILER_GNOME_SCHEMADIR=<dir>`. The backend environment is
/// owned here, never inherited: the parent branch re-executes this
/// test in a child process whose `keyfile` backend, `HOME`, and
/// `XDG_*` dirs all point at a fresh tempdir and whose session bus
/// is disabled, so no inherited `memory`/`keyfile`/`dconf`
/// configuration (an inherited `XDG_CONFIG_HOME` could still be the
/// user's real config) can be written. Re-exec is used because the
/// store's probe/read/write helpers and the `gsettings monitor`
/// spawner take no per-child env (only the `strv` seam does), and
/// the child process env is the one seam all of them inherit.
#[test]
#[ignore = "needs the compiled repo schema in OMNITILER_GNOME_SCHEMADIR"]
fn live_fixture_round_trip_and_monitor() {
    const NAME: &str = "linux_gnome::tests::live_fixture_round_trip_and_monitor";
    const CHILD_MARKER: &str = "OMNITILER_LIVE_FIXTURE_CHILD";
    const ROOT_ENV: &str = "OMNITILER_LIVE_FIXTURE_ROOT";
    if env::var_os(CHILD_MARKER).is_none() {
        let schemadir = env::var_os(SCHEMADIR_ENV)
            .filter(|value| !value.is_empty())
            .expect("OMNITILER_GNOME_SCHEMADIR must point at the fixture");
        assert!(
            Path::new(&schemadir).is_dir(),
            "OMNITILER_GNOME_SCHEMADIR must point at the compiled schema dir"
        );
        let root = tempfile::tempdir().expect("fixture root tempdir");
        for sub in ["config", "data", "state", "run", "home"] {
            fs::create_dir_all(root.path().join(sub)).expect("fixture subdir");
        }
        let output = Command::new(env::current_exe().expect("test binary path"))
            .args(["--exact", NAME, "--ignored", "--nocapture"])
            .env(CHILD_MARKER, "1")
            .env(ROOT_ENV, root.path().as_os_str())
            .env("GSETTINGS_BACKEND", "keyfile")
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("XDG_STATE_HOME", root.path().join("state"))
            .env("XDG_RUNTIME_DIR", root.path().join("run"))
            .env("HOME", root.path().join("home"))
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .expect("run fixture child");
        assert!(
            output.status.success(),
            "live fixture child failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    // Child branch: prove the owned environment before touching
    // GSettings, so a misconfigured spawn fails closed.
    let root = PathBuf::from(env::var_os(ROOT_ENV).expect("fixture root"));
    assert_eq!(
        env::var("GSETTINGS_BACKEND").ok().as_deref(),
        Some("keyfile")
    );
    assert_eq!(
        env::var_os("XDG_CONFIG_HOME"),
        Some(root.join("config").into_os_string())
    );
    assert_eq!(
        env::var_os("HOME"),
        Some(root.join("home").into_os_string())
    );
    assert_eq!(
        env::var("DBUS_SESSION_BUS_ADDRESS").as_deref(),
        Ok("disabled:"),
        "fixture child must not reach a session bus"
    );
    let schemadir = env::var_os(SCHEMADIR_ENV)
        .filter(|value| !value.is_empty())
        .expect("OMNITILER_GNOME_SCHEMADIR must point at the fixture");
    let store = GnomeSettingsStore::with_runner(
        Arc::new(ProcessRunner),
        "gsettings",
        SchemaLocation::Dir(PathBuf::from(schemadir)),
    );
    store.probe().expect("fixture schema probes");
    let snapshot = store.read_all_raw().expect("recursive snapshot");
    assert!(snapshot.contains_key("debug-logging"));
    assert_eq!(
        snapshot.get("debug-logging").map(String::as_str),
        Some("false")
    );

    let (tx, rx) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let monitor = spawn_gsettings_monitor(
        "gsettings",
        &store.monitor_args(),
        owned_keys(),
        tx,
        Arc::clone(&stop),
    )
    .expect("monitor spawns");
    store
        .set_and_verify_bool(DEBUG_LOGGING_KEY, true)
        .expect("write lands");
    let noticed = rx.recv_timeout(Duration::from_secs(10));
    store
        .set_and_verify_bool(DEBUG_LOGGING_KEY, false)
        .expect("fixture restored");
    stop.store(true, Ordering::Relaxed);
    drop(monitor);
    assert_eq!(
        noticed.expect("monitor must notice the fixture write"),
        ExternalChange::SettingsChanged
    );
}

#[test]
fn foreign_strv_round_trip_preserves_unknown_entries() {
    // The fake stores raw text per (schema, key); get/set for the
    // foreign schema must produce GVariant `as` text and read it
    // back verbatim, including entries this codec does not know.
    type ObservedInvocation = (String, Vec<(String, String)>);
    struct StrvFake {
        values: StdMutex<BTreeMap<(String, String), String>>,
        seen_env: StdMutex<Vec<ObservedInvocation>>,
    }
    impl CommandRunner for StrvFake {
        fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
            self.run_with_env(_program, args, &[])
        }
        fn run_with_env(
            &self,
            _program: &str,
            args: &[&str],
            env: &[(String, String)],
        ) -> Result<CommandOutput, String> {
            let joined: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
            let tag = joined.first().cloned().unwrap_or_default();
            self.seen_env
                .lock()
                .expect("lock")
                .push((tag, env.to_vec()));
            if joined.iter().any(|a| a == "get") {
                let schema = joined[joined.len() - 2].clone();
                let key = joined.last().expect("key").clone();
                let value = self
                    .values
                    .lock()
                    .expect("lock")
                    .get(&(schema, key))
                    .cloned()
                    .unwrap_or_else(|| "[]".to_owned());
                return Ok(CommandOutput {
                    success: true,
                    stdout: format!("{value}\n"),
                    stderr: String::new(),
                });
            }
            if joined.iter().any(|a| a == "set") {
                let schema = joined[joined.len() - 3].clone();
                let key = joined[joined.len() - 2].clone();
                let value = joined.last().expect("value").clone();
                self.values
                    .lock()
                    .expect("lock")
                    .insert((schema, key), value);
                return Ok(CommandOutput {
                    success: true,
                    stdout: String::new(),
                    stderr: String::new(),
                });
            }
            Ok(CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: "unhandled".to_owned(),
            })
        }
    }
    let fake = Arc::new(StrvFake {
        values: StdMutex::new(BTreeMap::from([(
            (
                "org.gnome.mutter.keybindings".to_owned(),
                "switch-windows".to_owned(),
            ),
            "['<Alt>Tab', 'mystery-entry', '']".to_owned(),
        )])),
        seen_env: StdMutex::new(Vec::new()),
    });
    let store =
        GnomeSettingsStore::with_runner(fake.clone(), "gsettings", SchemaLocation::SystemDefault);
    let env = vec![("GSETTINGS_BACKEND".to_owned(), "keyfile".to_owned())];
    let current = store
        .get_strv("org.gnome.mutter.keybindings", "switch-windows", &env)
        .expect("foreign read");
    assert_eq!(current, vec!["<Alt>Tab", "mystery-entry", ""]);
    // Rewrite with the known entry stripped, unknown entries kept.
    let kept: Vec<String> = current
        .iter()
        .filter(|entry| entry.as_str() != "<Alt>Tab")
        .cloned()
        .collect();
    store
        .set_strv_verified(
            "org.gnome.mutter.keybindings",
            "switch-windows",
            &kept,
            &env,
        )
        .expect("verified write");
    let stored = fake
        .values
        .lock()
        .expect("lock")
        .get(&(
            "org.gnome.mutter.keybindings".to_owned(),
            "switch-windows".to_owned(),
        ))
        .expect("stored")
        .clone();
    assert_eq!(stored, "['mystery-entry', '']");
    assert_eq!(
        store
            .get_strv("org.gnome.mutter.keybindings", "switch-windows", &env)
            .expect("read back"),
        kept
    );
    // Per-child env reached every child.
    assert!(
        fake.seen_env
            .lock()
            .expect("lock")
            .iter()
            .all(|(_, seen)| seen == &env)
    );
    // Empty vector writes `[]`.
    store
        .set_strv_verified("org.gnome.mutter.keybindings", "switch-windows", &[], &env)
        .expect("empty write");
    assert_eq!(
        store
            .get_strv("org.gnome.mutter.keybindings", "switch-windows", &env)
            .expect("empty read"),
        Vec::<String>::new()
    );
}

/// Compiled-fixture round-trip for the `as` seam: compiles the repo
/// schema into a temp dir and uses a per-child `keyfile` backend
/// under a temp `XDG_CONFIG_HOME`. Skips (does not fail) when the
/// host lacks `glib-compile-schemas`/`gsettings` or when
/// `GSETTINGS_BACKEND` is already set in this process, so no run
/// can touch foreign desktop state.
#[test]
fn compiled_fixture_strv_round_trip_isolated() {
    if env::var_os("GSETTINGS_BACKEND").is_some_and(|v| !v.is_empty()) {
        return;
    }
    let compile = Command::new("glib-compile-schemas")
        .arg("--version")
        .output();
    // Launch only: gsettings exits 1 even for `--version` when the host
    // has no schemas installed.
    let gsettings_ok = Command::new("gsettings")
        .arg("--version")
        .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
        .output()
        .is_ok();
    if compile.is_err() || !gsettings_ok {
        return;
    }
    let schema_dir = tempfile::tempdir().expect("schema tempdir");
    let config_dir = tempfile::tempdir().expect("config tempdir");
    let schema_xml = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../gnome/schemas/org.gnome.shell.extensions.omnitiler.gschema.xml");
    fs::copy(
        &schema_xml,
        schema_dir
            .path()
            .join("org.gnome.shell.extensions.omnitiler.gschema.xml"),
    )
    .expect("copy schema xml");
    let compiled = Command::new("glib-compile-schemas")
        .arg(schema_dir.path())
        .output()
        .expect("compile schemas");
    assert!(
        compiled.status.success(),
        "glib-compile-schemas failed: {}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let store = GnomeSettingsStore::with_runner(
        Arc::new(ProcessRunner),
        "gsettings",
        SchemaLocation::Dir(schema_dir.path().to_path_buf()),
    );
    let env = vec![
        ("GSETTINGS_BACKEND".to_owned(), "keyfile".to_owned()),
        (
            "DBUS_SESSION_BUS_ADDRESS".to_owned(),
            "disabled:".to_owned(),
        ),
        (
            "XDG_CONFIG_HOME".to_owned(),
            config_dir.path().to_string_lossy().into_owned(),
        ),
    ];
    let defaults = store
        .get_strv(GNOME_SCHEMA_ID, "omnitiler-focus-left", &env)
        .expect("compiled default reads");
    assert_eq!(defaults, vec!["<Super>h", "<Super>Left"]);
    let authored = vec!["<Super>h".to_owned(), "weird'\\entry".to_owned()];
    store
        .set_strv_verified(GNOME_SCHEMA_ID, "omnitiler-focus-left", &authored, &env)
        .expect("compiled write verifies");
    assert_eq!(
        store
            .get_strv(GNOME_SCHEMA_ID, "omnitiler-focus-left", &env)
            .expect("compiled read back"),
        authored
    );
    store
        .set_strv_verified(GNOME_SCHEMA_ID, "omnitiler-focus-left", &defaults, &env)
        .expect("compiled restore");
}

#[test]
fn process_runner_drains_pipe_sized_stdout_and_stderr() {
    // Both streams exceed the 64 KiB pipe buffer: a runner that waits
    // for exit before reading deadlocks until its deadline instead of
    // returning the child's output.
    let output = ProcessRunner
        .run(
            "sh",
            &[
                "-c",
                "head -c 262144 /dev/zero; head -c 262144 /dev/zero >&2",
            ],
        )
        .expect("pipe-sized output completes");
    assert!(output.success, "child failed: {}", output.stderr.len());
    assert_eq!(output.stdout.len(), 262_144);
    assert_eq!(output.stderr.len(), 262_144);
}

#[test]
fn process_runner_keeps_output_after_invalid_utf8() {
    let output = ProcessRunner
        .run("sh", &["-c", "printf 'a\\377b'; printf 'c\\377d' >&2"])
        .expect("read both pipes");
    assert!(output.success);
    assert_eq!(output.stdout, "a\u{fffd}b");
    assert_eq!(output.stderr, "c\u{fffd}d");
}

#[test]
fn per_display_workspaces_toggle_gated_on_shell_version() {
    // GNOME 50+: a writable toggle with the approved help text.
    let fake = Arc::new(FakeRunner::with_values(&[(
        "per-display-workspaces",
        "true",
    )]));
    let backend = fake_backend(Arc::clone(&fake));
    let sections = backend.platform_sections(catalog::SettingsPageId::Workspaces);
    let field = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces.per-display")
        .expect("per-display field");
    assert_eq!(field.label, "Workspaces per display (GNOME 50+)");
    assert_eq!(
        field.description,
        "Experimental: lock and unlock are untested"
    );
    assert_eq!(field.kind, PlatformFieldKind::Toggle { value: true });
    backend
        .set_platform_field("workspaces.per-display", PlatformFieldValue::Toggle(false))
        .expect("supported shell writes the key");
    assert_eq!(
        fake.values
            .lock()
            .expect("lock")
            .get("per-display-workspaces"),
        Some(&"false".to_owned())
    );

    // GNOME 49: read-only badge, writes refuse.
    let fake = Arc::new(FakeRunner::with_values(&[(
        "per-display-workspaces",
        "false",
    )]));
    *fake.shell_version.lock().expect("lock") = Some(Ok("49.8".to_owned()));
    let backend = fake_backend(Arc::clone(&fake));
    let sections = backend.platform_sections(catalog::SettingsPageId::Workspaces);
    let field = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces.per-display")
        .expect("per-display field");
    assert_eq!(
        field.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "Needs GNOME 50".to_owned(),
            severity: HealthSeverity::Advisory,
        }
    );
    assert!(
        backend
            .set_platform_field("workspaces.per-display", PlatformFieldValue::Toggle(true))
            .is_err()
    );
    assert!(
        backend
            .plan_platform_field("workspaces.per-display", PlatformFieldValue::Toggle(true))
            .is_err()
    );
}

#[test]
fn per_display_mode_replaces_primary_only_wording() {
    let fake = Arc::new(FakeRunner::with_values(&[
        ("workspaces-only-on-primary", "true"),
        ("per-display-workspaces", "true"),
    ]));
    let backend = fake_backend(Arc::clone(&fake));
    let sections = backend.platform_sections(catalog::SettingsPageId::Workspaces);
    let field = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces-only-on-primary")
        .expect("primary field");
    assert_eq!(
        field.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "OmniTiler manages workspaces on each display".to_owned(),
            severity: HealthSeverity::Healthy,
        }
    );
    let item = backend
        .health_items()
        .into_iter()
        .find(|item| item.id == "gnome-workspaces-only-on-primary")
        .expect("scope health item");
    assert_eq!(
        item.detail,
        "Mutter is set to workspaces-only-on-primary. OmniTiler manages workspaces on each display."
    );
}

#[test]
fn parse_shell_major_rejects_malformed_versions() {
    assert_eq!(parse_shell_major("50.2"), Some(50));
    assert_eq!(parse_shell_major("50"), Some(50));
    assert_eq!(parse_shell_major("49.8"), Some(49));
    assert_eq!(parse_shell_major("50foo"), None);
    assert_eq!(parse_shell_major(""), None);
    assert_eq!(parse_shell_major("50."), None);
    assert_eq!(parse_shell_major(".5"), None);
    assert_eq!(parse_shell_major("fifty"), None);
}

#[test]
fn per_display_claim_requires_proved_gnome_50() {
    // GNOME 49 with the key set and Mutter primary-only: no management
    // claim in either the badge or System Health.
    let fake = Arc::new(FakeRunner::with_values(&[
        ("workspaces-only-on-primary", "true"),
        ("per-display-workspaces", "true"),
    ]));
    *fake.shell_version.lock().expect("lock") = Some(Ok("49.8".to_owned()));
    let backend = fake_backend(Arc::clone(&fake));
    let sections = backend.platform_sections(catalog::SettingsPageId::Workspaces);
    let field = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces-only-on-primary")
        .expect("primary field");
    assert_eq!(
        field.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "Primary only".to_owned(),
            severity: HealthSeverity::Healthy,
        }
    );
    let item = backend
        .health_items()
        .into_iter()
        .find(|item| item.id == "gnome-workspaces-only-on-primary")
        .expect("scope health item");
    assert_eq!(
        item.detail,
        "Mutter is set to workspaces-only-on-primary. OmniTiler uses the primary-only scope."
    );

    // Malformed version ("50foo") with the key set: still no claim.
    let fake = Arc::new(FakeRunner::with_values(&[
        ("workspaces-only-on-primary", "true"),
        ("per-display-workspaces", "true"),
    ]));
    *fake.shell_version.lock().expect("lock") = Some(Ok("50foo".to_owned()));
    let backend = fake_backend(Arc::clone(&fake));
    let sections = backend.platform_sections(catalog::SettingsPageId::Workspaces);
    let field = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces-only-on-primary")
        .expect("primary field");
    assert_eq!(
        field.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "Primary only".to_owned(),
            severity: HealthSeverity::Healthy,
        }
    );

    // Missing/unreadable version with the key set: no claim, and
    // the toggle itself is unavailable rather than writable.
    let fake = Arc::new(FakeRunner::with_values(&[
        ("workspaces-only-on-primary", "true"),
        ("per-display-workspaces", "true"),
    ]));
    *fake.shell_version.lock().expect("lock") = Some(Err("no session bus".to_owned()));
    let backend = fake_backend(Arc::clone(&fake));
    let sections = backend.platform_sections(catalog::SettingsPageId::Workspaces);
    let field = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces-only-on-primary")
        .expect("primary field");
    assert_eq!(
        field.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "Primary only".to_owned(),
            severity: HealthSeverity::Healthy,
        }
    );
    let toggle = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces.per-display")
        .expect("per-display field");
    assert_eq!(
        toggle.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "Unavailable".to_owned(),
            severity: HealthSeverity::Advisory,
        }
    );
    assert!(
        backend
            .set_platform_field("workspaces.per-display", PlatformFieldValue::Toggle(false))
            .is_err()
    );
}

#[test]
fn workspaces_render_badge_and_toggle_agree_on_one_version_snapshot() {
    // The provider flips between calls: reading the version twice in
    // one render would pair a GNOME 50 badge claim with a
    // "Needs GNOME 50" toggle (or the reverse). Both fields must
    // follow the first, snapshot answer.
    let backend = |results: Vec<Result<String, String>>| {
        let fake = Arc::new(FakeRunner::with_values(&[
            ("workspaces-only-on-primary", "true"),
            ("per-display-workspaces", "true"),
        ]));
        fake_backend_with_provider(
            fake,
            Arc::new(SequenceShellVersionProvider {
                results,
                calls: StdMutex::new(0),
            }),
        )
    };

    let sections = backend(vec![Ok("50.0".to_owned()), Ok("49.8".to_owned())])
        .platform_sections(catalog::SettingsPageId::Workspaces);
    let badge = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces-only-on-primary")
        .expect("primary field");
    assert_eq!(
        badge.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "OmniTiler manages workspaces on each display".to_owned(),
            severity: HealthSeverity::Healthy,
        }
    );
    let toggle = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces.per-display")
        .expect("per-display field");
    assert_eq!(toggle.kind, PlatformFieldKind::Toggle { value: true });

    let sections = backend(vec![Ok("49.8".to_owned()), Ok("50.0".to_owned())])
        .platform_sections(catalog::SettingsPageId::Workspaces);
    let badge = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces-only-on-primary")
        .expect("primary field");
    assert_eq!(
        badge.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "Primary only".to_owned(),
            severity: HealthSeverity::Healthy,
        }
    );
    let toggle = sections[0]
        .fields
        .iter()
        .find(|f| f.id == "workspaces.per-display")
        .expect("per-display field");
    assert_eq!(
        toggle.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "Needs GNOME 50".to_owned(),
            severity: HealthSeverity::Advisory,
        }
    );
}

#[test]
fn workspaces_field_label_and_read_failure_severity() {
    // Explicit opt-out: the schema default is now per-display on, so
    // the primary-only badge needs this key set false to model it.
    let fake = Arc::new(FakeRunner::with_values(&[
        ("workspaces-only-on-primary", "true"),
        ("per-display-workspaces", "false"),
    ]));
    let backend = fake_backend(Arc::clone(&fake));
    let sections = backend.platform_sections(catalog::SettingsPageId::Workspaces);
    let field = &sections[0].fields[0];
    assert_eq!(field.label, "Workspaces only on primary");
    assert_eq!(
        field.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "Primary only".to_owned(),
            severity: HealthSeverity::Healthy,
        }
    );
    *fake.fail_get.lock().expect("lock") = true;
    let sections = backend.platform_sections(catalog::SettingsPageId::Workspaces);
    let field = &sections[0].fields[0];
    assert_eq!(
        field.kind,
        PlatformFieldKind::ReadOnlyStatus {
            badge: "Unavailable".to_owned(),
            severity: HealthSeverity::Advisory,
        },
        "a failed Mutter read is not healthy"
    );
    let item = backend
        .health_items()
        .into_iter()
        .find(|item| item.id == "gnome-workspaces-only-on-primary")
        .expect("scope health item on read failure");
    assert_eq!(item.severity, HealthSeverity::Advisory);
}

// This slot race is tested at the spawn/claim seam rather than
// through `DBusExtensionInfoResolver` because the resolver's
// session build always dials the session bus: a build worker
// gated mid-flight cannot be staged through the resolver entry
// without a live desktop (or a wedged bus), so the slot-clearing
// invariant is pinned directly here. The resolver-entry gate and
// deadline behaviour is covered by the tests below, which use
// this seam only to hold the slot while the real entry runs.
#[test]
fn extension_build_slot_is_owned_and_cleared_by_the_worker() {
    use std::sync::atomic::Ordering as AtomicOrdering;
    use std::sync::mpsc;
    // A build worker gated by the test: it cannot finish, send, or
    // clear the slot until the gate opens. No sleeps anywhere:
    // every synchronisation point is a channel whose state is
    // determined by the gate.
    let (started_sender, started_receiver) = mpsc::channel::<()>();
    let (gate_sender, gate_receiver) = mpsc::channel::<()>();
    let receiver = spawn_extension_build(
        Instant::now() + Duration::from_secs(30),
        &|| true,
        move || {
            started_sender.send(()).expect("started signal");
            // Release is a send or the gate sender dropping.
            gate_receiver.recv().ok();
            7_u8
        },
    )
    .expect("gate open")
    .expect("spawn gated build");
    started_receiver.recv().expect("worker started");
    // The slot was claimed before the spawn returned.
    assert!(EXTENSION_BUILD_IN_FLIGHT.load(AtomicOrdering::SeqCst));
    // The caller deadline expiring now (try_recv empty: the gated
    // worker cannot have sent) must not touch the slot. In the old
    // ordering the caller stored `true` on timeout and, if the
    // worker had just cleared it, the flag stuck forever.
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    // A concurrent caller waits for the in-flight build instead of
    // getting a false no-discovery result.
    let (claimed_sender, claimed_receiver) = mpsc::channel::<Result<bool, ()>>();
    let waiter = std::thread::spawn(move || {
        let claimed = claim_extension_build(Instant::now() + Duration::from_secs(30), &|| true);
        claimed_sender.send(claimed).expect("claimed signal");
    });
    assert!(matches!(
        claimed_receiver.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    drop(gate_sender);
    assert_eq!(receiver.recv().expect("build result"), 7);
    assert_eq!(claimed_receiver.recv().expect("waiter claim"), Ok(true));
    waiter.join().expect("waiter thread");
    // The waiter now holds the slot with no worker behind it; give
    // it back for other tests.
    EXTENSION_BUILD_IN_FLIGHT.store(false, AtomicOrdering::SeqCst);
    // A panicking worker still clears the slot (drop guard drops
    // before the sender, so the disconnect below happens after).
    let panicking = spawn_extension_build(
        Instant::now() + Duration::from_secs(30),
        &|| true,
        || -> u8 { panic!("extension build boom") },
    )
    .expect("gate open")
    .expect("spawn panicking build");
    assert!(matches!(panicking.recv(), Err(mpsc::RecvError)));
    assert!(!EXTENSION_BUILD_IN_FLIGHT.load(AtomicOrdering::SeqCst));
}

// Resolver-entry regressions run in a re-execed child process
// (run_child): the build slot is a process static, so isolation
// keeps them from racing the parent-process slot test at default
// threading, and the child's environment is the only safe way to
// point the session resolver at a private bus (this crate forbids
// the unsafe that env::set_var needs). The seam worker below
// only holds the slot; the code under assertion is the resolver.
const CHILD_ENV: &str = "OMNITILER_EXTENSION_TEST_CHILD";
/// Bus directory handed to the slow child: it derives its
/// `ready`/`release`/`dispatched` marker files from this.
const DIR_ENV: &str = "OMNITILER_EXTENSION_TEST_DIR";
const TEST_EXTENSION_PATH: &str = "/tmp/omnitiler-test-extension";

struct FakeExtensionInfo {
    delay: Duration,
    dispatched: Option<PathBuf>,
}

struct FakeShell {
    delay: Duration,
    entered: Option<PathBuf>,
}

// Served as a property so zbus's automatic
// `org.freedesktop.DBus.Properties` interface answers the
// provider's `Get(org.gnome.Shell, ShellVersion)` call.
#[zbus::interface(name = "org.gnome.Shell")]
impl FakeShell {
    #[zbus(property, name = "ShellVersion")]
    fn shell_version(&self) -> String {
        // One-shot delay: only the first Get after the entered
        // file is (re)created sleeps, so an overlapping second
        // lookup is not delay-stacked against its own deadline.
        let first = match &self.entered {
            Some(file) => std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(file)
                .is_ok(),
            None => true,
        };
        if first && !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        "50.2".to_owned()
    }
}

#[zbus::interface(name = "org.gnome.Shell.Extensions")]
impl FakeExtensionInfo {
    #[zbus(name = "GetExtensionInfo")]
    fn get_extension_info(&self, _uuid: String) -> HashMap<String, zbus::zvariant::OwnedValue> {
        if let Some(file) = &self.dispatched {
            let _ = std::fs::write(file, b"dispatched");
        }
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        HashMap::from([(
            "path".to_owned(),
            zbus::zvariant::OwnedValue::try_from(zbus::zvariant::Value::from(TEST_EXTENSION_PATH))
                .expect("owned path value"),
        )])
    }
}

/// A spawned child that is killed and reaped on drop, including
/// on panic paths (a failed ready wait, a startup failure);
/// optionally removes its directory afterwards. Shared by the
/// bus daemon and the re-execed resolver child.
struct ReapedChild {
    // `Option` so `wait_with_output` can take ownership of the
    // child; once taken, the guard has nothing left to reap.
    child: Option<std::process::Child>,
    dir: Option<PathBuf>,
}

impl ReapedChild {
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.child
            .as_mut()
            .expect("child already consumed")
            .try_wait()
    }

    fn wait_with_output(&mut self) -> std::io::Result<std::process::Output> {
        self.child
            .take()
            .expect("child already consumed")
            .wait_with_output()
    }
}

impl Drop for ReapedChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(dir) = &self.dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Packaged session config for the `dbus-daemon` on PATH, when
/// present: the same discovery as the daemon-control private bus,
/// for environments where `--session`'s compiled-in config path
/// does not exist.
fn packaged_session_config() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
        let candidate = dir.join("dbus-daemon");
        if !std::fs::metadata(&candidate)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        {
            continue;
        }
        let resolved = std::fs::canonicalize(candidate).ok()?;
        let config = resolved
            .parent()?
            .parent()?
            .join("share/dbus-1/session.conf");
        return config.is_file().then_some(config);
    }
    None
}

/// Private bus plus fake server. The daemon guard is installed
/// from before serving starts, so a startup panic still kills,
/// reaps and cleans up.
struct PrivateBus {
    _daemon: ReapedChild,
    address: String,
    dir: PathBuf,
    _server: Option<zbus::blocking::Connection>,
}

impl PrivateBus {
    /// Start a private bus and serve the fake extension info on
    /// it. `--print-address=1` is the ready signal: the daemon
    /// prints its address only once listening, so no connect
    /// retry or polling is needed. `dispatched_name` is a file
    /// the fake creates on entry, proving the call was dispatched.
    fn start(delay: Duration, dispatched_name: Option<&str>) -> Self {
        Self::start_with_shell_delay(delay, dispatched_name, Duration::ZERO, None)
    }

    fn start_with_shell_delay(
        delay: Duration,
        dispatched_name: Option<&str>,
        shell_delay: Duration,
        shell_entered_name: Option<&str>,
    ) -> Self {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        use std::time::SystemTime;
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnitiler-extension-bus-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default(),
            seq
        ));
        std::fs::create_dir_all(&dir).expect("create private bus dir");
        let socket_arg = format!("--address=unix:path={}", dir.join("bus.sock").display());
        let mut command = Command::new("dbus-daemon");
        match packaged_session_config() {
            Some(config) => {
                command.arg(format!("--config-file={}", config.display()));
            }
            None => {
                command.arg("--session");
            }
        }
        let child = command
            .args(["--nofork", "--print-address=1"])
            .arg(socket_arg)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start dbus-daemon");
        let mut bus = Self {
            _daemon: ReapedChild {
                child: Some(child),
                dir: Some(dir.clone()),
            },
            address: String::new(),
            dir: dir.clone(),
            _server: None,
        };
        let mut stdout = bus
            ._daemon
            .child
            .as_mut()
            .expect("daemon child")
            .stdout
            .take()
            .expect("daemon stdout");
        let (sender, receiver) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(&mut stdout).read_line(&mut line);
            let _ = sender.send(line);
        });
        bus.address = match receiver.recv_timeout(Duration::from_secs(10)) {
            Ok(line) if !line.trim().is_empty() => line.trim().to_owned(),
            _ => panic!("dbus-daemon did not report its address"),
        };
        let dispatched = dispatched_name.map(|name| dir.join(name));
        let shell_entered = shell_entered_name.map(|name| dir.join(name));
        bus._server = Some(
            zbus::blocking::connection::Builder::address(bus.address.as_str())
                .and_then(|builder| {
                    builder
                        .serve_at(
                            SHELL_EXTENSIONS_PATH,
                            FakeExtensionInfo { delay, dispatched },
                        )?
                        .serve_at(
                            SHELL_OBJECT_PATH,
                            FakeShell {
                                delay: shell_delay,
                                entered: shell_entered,
                            },
                        )?
                        .name(SHELL_EXTENSIONS_BUS)?
                        .build()
                })
                .expect("serve fake extension info"),
        );
        bus._server
            .as_ref()
            .expect("fake server connection")
            .request_name(SHELL_BUS)
            .expect("own fake shell name");
        bus
    }
}

fn wait_for_file(path: &Path, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Re-exec this test binary running only `test_name`, with the
/// child marker (and any `envs`) set and, for a bus test, the
/// session address pointed at `bus`. When `ready` and `release`
/// are given, waits for `ready` (the child's resolver thread is
/// entering the lookup with the slot held), holds a further
/// 800 ms so the wait consumes deadline budget, then creates
/// `release`. The child's assertions decide the scenario; the
/// `ReapedChild` guard kills and reaps it on timeout and on any
/// panic (including a missing ready marker). Returns
/// spawn-to-exit wall time.
fn run_child(
    test_name: &str,
    bus: Option<&PrivateBus>,
    envs: &[(&str, &std::ffi::OsStr)],
    ready: Option<&Path>,
    release: Option<&Path>,
) -> Duration {
    use std::process::{Command, Stdio};
    let started = Instant::now();
    let mut command = Command::new(std::env::current_exe().expect("test binary path"));
    command
        .arg("--exact")
        .arg(test_name)
        .arg("--nocapture")
        .env(CHILD_ENV, "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(bus) = bus {
        command.env("DBUS_SESSION_BUS_ADDRESS", &bus.address);
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    let mut child = ReapedChild {
        child: Some(command.spawn().expect("spawn child test process")),
        dir: None,
    };
    if let (Some(ready), Some(release)) = (ready, release) {
        wait_for_file(ready, "child never reached its lookup");
        std::thread::sleep(Duration::from_millis(800));
        std::fs::write(release, b"release").expect("create release file");
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    let output = loop {
        match child.try_wait().expect("poll child test process") {
            Some(_) => break child.wait_with_output().expect("child output"),
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            None => panic!("child test process {test_name} exceeded its 15 s bound"),
        }
    };
    let elapsed = started.elapsed();
    assert!(
        output.status.success(),
        "child resolver scenario {test_name} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    elapsed
}

fn in_child() -> bool {
    std::env::var_os(CHILD_ENV).is_some()
}

#[test]
fn extension_path_gated_stops_promptly_when_gate_closes_during_slot_wait() {
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
    use std::sync::mpsc;
    const NAME: &str =
        "linux_gnome::tests::extension_path_gated_stops_promptly_when_gate_closes_during_slot_wait";
    if !in_child() {
        run_child(NAME, None, &[], None, None);
        return;
    }
    let (started_sender, started_receiver) = mpsc::channel::<()>();
    let (release_sender, release_receiver) = mpsc::channel::<()>();
    let held = spawn_extension_build(
        Instant::now() + Duration::from_secs(30),
        &|| true,
        move || {
            started_sender.send(()).expect("started signal");
            release_receiver.recv().ok();
            7_u8
        },
    )
    .expect("gate open")
    .expect("spawn gated slot holder");
    started_receiver.recv().expect("slot holder started");
    // Counting gate: admits the first checks, then closes inside
    // the slot wait regardless of scheduler timing.
    let gate_calls = std::sync::Arc::new(AtomicUsize::new(0));
    let counting_gate = std::sync::Arc::clone(&gate_calls);
    let gate = move || counting_gate.fetch_add(1, AtomicOrdering::SeqCst) < 3;
    let (done_sender, done_receiver) = mpsc::channel::<(Duration, Result<Option<PathBuf>, ()>)>();
    let resolver_thread = std::thread::spawn(move || {
        let started = Instant::now();
        let result = DBusExtensionInfoResolver.extension_path_gated(&gate);
        done_sender
            .send((started.elapsed(), result))
            .expect("outcome signal");
    });
    let outcome = done_receiver.recv_timeout(Duration::from_millis(750)).ok();
    drop(release_sender);
    assert_eq!(held.recv().expect("slot holder result"), 7);
    resolver_thread.join().expect("resolver thread");
    let (elapsed, result) = outcome.expect("resolver stopped promptly after gate closed");
    assert_eq!(result, Err(()), "superseded caller reports gate-closed");
    assert!(
        elapsed < Duration::from_millis(750),
        "gate closure took {elapsed:?} to stop the slot wait"
    );
}

#[test]
fn extension_path_resolves_through_private_bus() {
    const NAME: &str = "linux_gnome::tests::extension_path_resolves_through_private_bus";
    if in_child() {
        assert_eq!(
            DBusExtensionInfoResolver.extension_path(),
            Some(PathBuf::from(TEST_EXTENSION_PATH))
        );
        return;
    }
    let bus = PrivateBus::start(Duration::ZERO, None);
    run_child(NAME, Some(&bus), &[], None, None);
}

#[test]
fn extension_path_single_deadline_spans_slot_wait_and_method_call() {
    use std::sync::mpsc;
    const NAME: &str =
        "linux_gnome::tests::extension_path_single_deadline_spans_slot_wait_and_method_call";
    if in_child() {
        let dir = PathBuf::from(std::env::var_os(DIR_ENV).expect("bus dir"));
        let ready = dir.join("ready");
        let release = dir.join("release");
        let dispatched = dir.join("dispatched");
        let (started_sender, started_receiver) = mpsc::channel::<()>();
        let (release_sender, release_receiver) = mpsc::channel::<()>();
        let held = spawn_extension_build(
            Instant::now() + Duration::from_secs(30),
            &|| true,
            move || {
                started_sender.send(()).expect("started signal");
                release_receiver.recv().ok();
                7_u8
            },
        )
        .expect("gate open")
        .expect("spawn gated slot holder");
        started_receiver.recv().expect("slot holder started");
        // The resolver thread signals readiness just before
        // entering the lookup; the slot is already held, so its
        // claim must wait from that point. The parent releases
        // the slot 800 ms after the signal.
        let (done_sender, done_receiver) =
            mpsc::channel::<(Duration, Result<Option<PathBuf>, ()>)>();
        let resolver_thread = std::thread::spawn(move || {
            let _ = std::fs::write(&ready, b"ready");
            let started = Instant::now();
            let result = DBusExtensionInfoResolver.extension_path_gated(&|| true);
            done_sender
                .send((started.elapsed(), result))
                .expect("outcome signal");
        });
        wait_for_file(&release, "parent never released the slot");
        drop(release_sender);
        assert_eq!(held.recv().expect("slot holder result"), 7);
        let (elapsed, result) = done_receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("resolver outcome within bound");
        resolver_thread.join().expect("resolver thread");
        assert_eq!(result, Ok(None), "past-deadline slow reply is dropped");
        assert!(
            elapsed < Duration::from_millis(2600),
            "lookup took {elapsed:?}, past its single 2 s deadline"
        );
        assert!(
            dispatched.exists(),
            "method was dispatched before the deadline return"
        );
        return;
    }
    let bus = PrivateBus::start(Duration::from_millis(2500), Some("dispatched"));
    let ready = bus.dir.join("ready");
    let release = bus.dir.join("release");
    let envs = [(DIR_ENV, bus.dir.as_os_str())];
    let elapsed = run_child(NAME, Some(&bus), &envs, Some(&ready), Some(&release));
    assert!(
        elapsed < Duration::from_secs(6),
        "child scenario took {elapsed:?} in wall time"
    );
}

/// The 500 ms `SHELL_VERSION_TIMEOUT` alone bounds only the
/// zbus *method* call: session-bus establishment (`build`:
/// connect/auth/Hello) blocked indefinitely on a socket that
/// accepts and never speaks. The provider therefore runs the
/// whole lookup on one slot-owning worker under one deadline
/// that also covers waiting for the slot: a caller overlapping
/// a healthy in-flight lookup waits within its own budget and
/// then looks up itself, a caller behind a hung worker returns
/// unproved at its deadline without stacking a second worker,
/// and once the parked worker exits a later call looks up
/// again. Stall and healthy scenarios run in re-execed children
/// (`run_child`); bounds here are generous sanity margins.
#[test]
fn dbus_shell_version_provider_establishment_respects_timeout() {
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::sync::mpsc;
    const NAME: &str =
        "linux_gnome::tests::dbus_shell_version_provider_establishment_respects_timeout";
    const MODE_ENV: &str = "OMNITILER_SHELL_VERSION_TEST_MODE";
    // Call the provider on a side thread so a regression that
    // blocks forever fails this test by channel timeout instead
    // of wedging the child until the parent's 15 s kill.
    fn call_bounded() -> (Duration, Result<String, String>) {
        let (sender, receiver) = mpsc::channel::<(Duration, Result<String, String>)>();
        std::thread::spawn(move || {
            let started = Instant::now();
            let result = DBusShellVersionProvider.shell_version();
            let _ = sender.send((started.elapsed(), result));
        });
        receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("provider call blocked beyond sane margin")
    }
    if in_child() {
        if std::env::var_os(MODE_ENV).is_some() {
            // Healthy overlap: the fake Shell delays only its
            // first Get (one-shot entered file), so a second
            // call begun while the slot is held overlaps with
            // the first lookup. Under load the 100 ms window
            // can be missed, so check the slot state in this
            // child immediately before the second call and
            // retry boundedly; missing every attempt fails
            // explicitly instead of passing unoverlapped. Both
            // callers must succeed: the second waits for the
            // slot within its own budget, then looks up (the
            // fake's delay is already spent, so it is instant).
            let bus_dir = PathBuf::from(std::env::var_os(DIR_ENV).expect("bus dir"));
            let entered = bus_dir.join("shell-entered");
            let overlap_deadline = Instant::now() + Duration::from_secs(10);
            let mut overlapped = false;
            while !overlapped {
                let _ = std::fs::remove_file(&entered);
                let (sender, receiver) = mpsc::channel::<Result<String, String>>();
                std::thread::spawn(move || {
                    let _ = sender.send(DBusShellVersionProvider.shell_version());
                });
                wait_for_file(&entered, "first lookup never dispatched");
                let slot_held = *SHELL_VERSION_SLOT.state();
                if slot_held {
                    let (_elapsed, second) = call_bounded();
                    assert_eq!(second, Ok("50.2".to_owned()), "overlapping healthy lookup");
                    overlapped = true;
                }
                let first = receiver
                    .recv_timeout(Duration::from_secs(5))
                    .expect("first lookup blocked beyond sane margin");
                assert_eq!(first, Ok("50.2".to_owned()), "first healthy lookup");
                if !overlapped {
                    assert!(
                        Instant::now() < overlap_deadline,
                        "never observed an overlapping lookup under load"
                    );
                }
            }
            // Twenty direct back-to-back lookups on one bounded
            // thread never spuriously observe a held slot.
            let (sender, receiver) = mpsc::channel::<Result<(), String>>();
            std::thread::spawn(move || {
                let outcome =
                    (0..20).try_for_each(|_| match DBusShellVersionProvider.shell_version() {
                        Ok(version) if version == "50.2" => Ok(()),
                        other => Err(format!("sequential lookup returned {other:?}")),
                    });
                let _ = sender.send(outcome);
            });
            let sequential = receiver
                .recv_timeout(Duration::from_secs(10))
                .expect("sequential lookups blocked beyond sane margin");
            assert_eq!(sequential, Ok(()), "back-to-back healthy lookups");
            return;
        }
        let dir = PathBuf::from(std::env::var_os(DIR_ENV).expect("stall dir"));
        let listener = UnixListener::bind(dir.join("bus.sock")).expect("bind stalling fake bus");
        let streams = Arc::new(StdMutex::new(Vec::<UnixStream>::new()));
        let (accepted_sender, accepted_receiver) = mpsc::channel::<()>();
        let server_streams = Arc::clone(&streams);
        std::thread::spawn(move || {
            while let Ok((stream, _)) = listener.accept() {
                server_streams.lock().expect("streams lock").push(stream);
                let _ = accepted_sender.send(());
            }
        });
        // Stalled establishment: the caller still returns
        // unproved within a sane margin of the 500 ms budget.
        let (_elapsed, result) = call_bounded();
        assert!(
            result.is_err(),
            "stalled lookup is unproved, got {result:?}"
        );
        accepted_receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("lookup worker connected to the stalled bus");
        // While that worker is parked in establishment, a
        // second call waits within its own budget, returns
        // unproved at its deadline, and starts no second
        // worker (no new connection).
        let (_elapsed, result) = call_bounded();
        assert!(
            result.is_err(),
            "concurrent call behind hung worker is unproved, got {result:?}"
        );
        assert!(
            matches!(accepted_receiver.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "concurrent call stacked a second worker connection"
        );
        // Recovery: closing the stalled stream ends the parked
        // worker, which alone releases the slot; the next call
        // performs a fresh lookup (a new connection) instead of
        // failing immediately on a stuck slot.
        streams.lock().expect("streams lock").clear();
        // The worker's exit is observable only through the slot
        // it alone releases, so retry until a call claims it
        // and connects afresh (the accepted notification),
        // bounded by a sane deadline.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let (_elapsed, result) = call_bounded();
            assert!(
                result.is_err(),
                "still-stalled lookup is unproved, got {result:?}"
            );
            if accepted_receiver.try_recv().is_ok() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "slot never released by exiting worker"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    use std::time::SystemTime;
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "omnitiler-shell-version-stall-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default(),
        seq
    ));
    std::fs::create_dir_all(&dir).expect("create stall dir");
    let address = format!("unix:path={}", dir.join("bus.sock").display());
    let address_os = std::ffi::OsString::from(address);
    let envs = [
        (DIR_ENV, dir.as_os_str()),
        ("DBUS_SESSION_BUS_ADDRESS", address_os.as_os_str()),
    ];
    let elapsed = run_child(NAME, None, &envs, None, None);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        elapsed < Duration::from_secs(12),
        "stall child scenario took {elapsed:?} in wall time"
    );
    let bus = PrivateBus::start_with_shell_delay(
        Duration::ZERO,
        None,
        Duration::from_millis(100),
        Some("shell-entered"),
    );
    let envs = [
        (MODE_ENV, std::ffi::OsStr::new("healthy")),
        (DIR_ENV, bus.dir.as_os_str()),
    ];
    let elapsed = run_child(NAME, Some(&bus), &envs, None, None);
    assert!(
        elapsed < Duration::from_secs(12),
        "healthy child scenario took {elapsed:?} in wall time"
    );
}
