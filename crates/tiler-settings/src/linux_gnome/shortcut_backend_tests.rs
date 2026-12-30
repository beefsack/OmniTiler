use super::*;
use crate::linux_gnome::CommandOutput;
use std::sync::Mutex as StdMutex;
use tiler_core::shortcuts::ShortcutOverrides;

const WM: &str = "org.gnome.desktop.wm.keybindings";
const MUTTER: &str = "org.gnome.mutter.keybindings";
const SHELL: &str = "org.gnome.shell.keybindings";
const TILING: &str = "org.gnome.shell.extensions.tiling-assistant";

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

#[derive(Default)]
struct FakeRunner {
    values: StdMutex<BTreeMap<(String, String), Vec<String>>>,
    scalars: StdMutex<BTreeMap<(String, String), String>>,
    avail: StdMutex<Vec<String>>,
    raw_extra: StdMutex<Vec<(String, String, String)>>,
    calls: StdMutex<Vec<String>>,
    fail_gets: StdMutex<BTreeSet<(String, String)>>,
    fail_get_counts: StdMutex<BTreeMap<(String, String), usize>>,
    invalid_gets: StdMutex<BTreeSet<(String, String)>>,
    set_events: StdMutex<Vec<String>>,
}

impl FakeRunner {
    fn seeded() -> Arc<Self> {
        let fake = Arc::new(Self::default());
        fake.scalars.lock().expect("scalars").insert(
            (
                GNOME_SCHEMA_ID.to_owned(),
                SHORTCUT_BACKEND_STATE_KEY.to_owned(),
            ),
            String::new(),
        );
        *fake.avail.lock().expect("avail") = vec![
            MUTTER.to_owned(),
            WM.to_owned(),
            SHELL.to_owned(),
            TILING.to_owned(),
        ];
        fake.plant(WM, "minimize", &["<Super>h", "mystery-entry", "<Super>H"]);
        fake.plant(MUTTER, "switch-windows", &["<Alt>Tab", "<Super>j"]);
        fake.plant(SHELL, "message-tray", &["<Super>v"]);
        fake.plant(TILING, "foo", &["<Super>h"]);
        fake.raw_extra.lock().expect("raw").push((
            MUTTER.to_owned(),
            "dynamic-workspaces".to_owned(),
            "false".to_owned(),
        ));
        fake
    }

    fn fail_get(&self, schema: &str, key: &str) {
        self.fail_gets
            .lock()
            .expect("fail-gets")
            .insert((schema.to_owned(), key.to_owned()));
    }

    fn fail_get_times(&self, schema: &str, key: &str, times: usize) {
        self.fail_get_counts
            .lock()
            .expect("fail-get-counts")
            .insert((schema.to_owned(), key.to_owned()), times);
    }

    fn invalid_get(&self, schema: &str, key: &str) {
        self.invalid_gets
            .lock()
            .expect("invalid-gets")
            .insert((schema.to_owned(), key.to_owned()));
    }

    fn plant(&self, schema: &str, key: &str, entries: &[&str]) {
        self.values
            .lock()
            .expect("values")
            .insert((schema.to_owned(), key.to_owned()), words(entries));
    }

    fn value(&self, schema: &str, key: &str) -> Vec<String> {
        self.values
            .lock()
            .expect("values")
            .get(&(schema.to_owned(), key.to_owned()))
            .cloned()
            .unwrap_or_default()
    }

    fn payload_scalar(&self) -> String {
        self.scalars
            .lock()
            .expect("scalars")
            .get(&(
                GNOME_SCHEMA_ID.to_owned(),
                SHORTCUT_BACKEND_STATE_KEY.to_owned(),
            ))
            .cloned()
            .unwrap_or_default()
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls").clone()
    }

    fn set_calls(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|call| call.starts_with("set "))
            .collect()
    }

    fn clear_calls(&self) {
        self.calls.lock().expect("calls").clear();
        self.set_events.lock().expect("set-events").clear();
    }

    fn set_calls_for(&self, schema: &str, key: &str) -> Vec<String> {
        self.set_calls()
            .into_iter()
            .filter(|call| call.starts_with(&format!("set {schema} {key} ")))
            .collect()
    }

    fn note_set(&self, schema: &str, key: &str) {
        self.set_events
            .lock()
            .expect("set-events")
            .push(format!("{schema}/{key}"));
    }

    fn has_set_event(&self, schema: &str, key: &str) -> bool {
        self.set_events
            .lock()
            .expect("set-events")
            .iter()
            .any(|event| event == &format!("{schema}/{key}"))
    }
}

impl CommandRunner for FakeRunner {
    fn run(&self, _program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        self.run_scripted(args)
    }
    fn run_with_env(
        &self,
        _program: &str,
        args: &[&str],
        _env: &[(String, String)],
    ) -> Result<CommandOutput, String> {
        self.run_scripted(args)
    }
}

impl FakeRunner {
    fn run_scripted(&self, args: &[&str]) -> Result<CommandOutput, String> {
        let mut argv: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        if argv.first().is_some_and(|a| a == "--schemadir") {
            argv.drain(..2);
        }
        self.calls.lock().expect("calls").push(argv.join(" "));
        let ok = |stdout: String| CommandOutput {
            success: true,
            stdout,
            stderr: String::new(),
        };
        match argv.first().map(String::as_str) {
            Some("list-schemas") => Ok(ok(format!(
                "{}\n",
                self.avail.lock().expect("avail").join("\n")
            ))),
            Some("list-recursively") if argv.len() == 2 => {
                let schema = argv[1].clone();
                let mut by_key: BTreeMap<String, String> = BTreeMap::new();
                if schema == GNOME_SCHEMA_ID {
                    // The own schema always carries every supported
                    // action key (empty unless planted/written).
                    for action in HostPlatform::Gnome.capabilities().supported_actions {
                        let key = own_shortcut_key(action);
                        by_key.insert(key.clone(), format!("{schema} {key} []"));
                    }
                }
                for ((s, k), v) in self.values.lock().expect("values").iter() {
                    if s == &schema {
                        by_key.insert(
                            k.clone(),
                            format!(
                                "{s} {k} {}",
                                super::super::gnome_shortcuts::format_strv_value(v)
                            ),
                        );
                    }
                }
                for (s, k, text) in self.raw_extra.lock().expect("raw").iter() {
                    if s == &schema {
                        by_key.insert(k.clone(), format!("{s} {k} {text}"));
                    }
                }
                Ok(ok(format!(
                    "{}\n",
                    by_key.into_values().collect::<Vec<_>>().join("\n")
                )))
            }
            Some("get") if argv.len() == 3 => {
                let (schema, key) = (argv[1].clone(), argv[2].clone());
                if self
                    .fail_gets
                    .lock()
                    .expect("fail-gets")
                    .contains(&(schema.clone(), key.clone()))
                {
                    return Err(format!("No such schema \"{schema}\""));
                }
                {
                    let mut counts = self.fail_get_counts.lock().expect("fail-get-counts");
                    let remaining = counts
                        .get_mut(&(schema.clone(), key.clone()))
                        .filter(|count| **count > 0);
                    if let Some(count) = remaining {
                        *count -= 1;
                        return Err(format!("No such schema \"{schema}\""));
                    }
                }
                if self
                    .invalid_gets
                    .lock()
                    .expect("invalid-gets")
                    .contains(&(schema.clone(), key.clone()))
                {
                    return Ok(ok("true\n".to_owned()));
                }
                if let Some(scalar) = self
                    .scalars
                    .lock()
                    .expect("scalars")
                    .get(&(schema.clone(), key.clone()))
                {
                    return Ok(ok(format!("'{}'\n", escape_gvariant_string(scalar))));
                }
                Ok(ok(format!(
                    "{}\n",
                    super::super::gnome_shortcuts::format_strv_value(&self.value(&schema, &key))
                )))
            }
            Some("set") if argv.len() == 4 => {
                let (schema, key, text) = (argv[1].clone(), argv[2].clone(), argv[3].clone());
                self.note_set(&schema, &key);
                if self
                    .scalars
                    .lock()
                    .expect("scalars")
                    .contains_key(&(schema.clone(), key.clone()))
                {
                    let value = parse_gvariant_string(&text)?;
                    self.scalars
                        .lock()
                        .expect("scalars")
                        .insert((schema, key), value);
                } else {
                    let stored = super::super::gnome_shortcuts::parse_strv_value(&text)
                        .map_err(|e| e.to_string())?;
                    self.values
                        .lock()
                        .expect("values")
                        .insert((schema, key), stored);
                }
                Ok(ok(String::new()))
            }
            _ => Err(format!("unhandled fake argv: {argv:?}")),
        }
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    fake: Arc<FakeRunner>,
    backend: GnomeShortcutBackend,
    ledger_path: PathBuf,
}

fn fixture() -> Fixture {
    let fake = FakeRunner::seeded();
    let dir = tempfile::tempdir().expect("tempdir");
    let ledger_path = dir.path().join("gnome-shortcut-preimage.json");
    let store = GnomeSettingsStore::with_runner(
        fake.clone(),
        "gsettings",
        SchemaLocation::Dir(PathBuf::from("/fake/schemas")),
    );
    let backend = GnomeShortcutBackend::new(store, Some(ledger_path.clone()));
    fake.clear_calls();
    Fixture {
        _dir: dir,
        fake,
        backend,
        ledger_path,
    }
}

fn default_intent() -> ShortcutSettings {
    ShortcutSettings {
        profile: ShortcutProfile::Cosmic,
        conflict_mode: ConflictMode::OverrideOs,
        primary_modifier: PrimaryModifierRole::Super,
        overrides: ShortcutOverrides::new(),
    }
}

fn chord(text: &str) -> Chord {
    Chord::parse(text).expect("chord")
}

fn ledger_entry(fixture: &Fixture, key: &str) -> Option<PreimageEntry<Vec<String>>> {
    let locked = LockedGnomeShortcutLedger::open(&fixture.ledger_path).expect("open ledger");
    locked.ledger().entries().get(key).cloned()
}

fn auto_restore(fixture: &Fixture) {
    let outcome = super::super::shortcut_ledger::restore_shortcuts_at_with(
        &fixture.ledger_path,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
    )
    .expect("auto restore");
    assert!(!outcome.is_empty());
}

#[test]
fn payload_roundtrip_preserves_arbitrary_entries() {
    let approval = Approval {
        holder: format!("{WM}/minimize"),
        action: ActionId::FocusLeft,
        removed: words(&["<Super>h"]),
        before: vec![
            "<Super>h".to_owned(),
            "a,b\tc\nd%é".to_owned(),
            "-".to_owned(),
            String::new(),
        ],
        after: vec!["a,b\tc\nd%é".to_owned(), "-".to_owned(), String::new()],
    };
    let intent = ShortcutSettings {
        overrides: ShortcutOverrides::from([
            (ActionId::FocusLeft, vec![chord("Primary+H")]),
            (ActionId::ToggleFloat, Vec::new()),
        ]),
        ..default_intent()
    };
    let text = encode_payload(&intent, std::slice::from_ref(&approval));
    let parsed = parse_payload(&text).expect("parse payload");
    assert_eq!(parsed.intent, intent);
    assert_eq!(parsed.approvals, vec![approval]);
}

#[test]
fn payload_rejects_unknown_missing_wrong_version_and_keep_os_approvals() {
    let approval = Approval {
        holder: format!("{WM}/minimize"),
        action: ActionId::FocusLeft,
        removed: words(&["<Super>h"]),
        before: words(&["<Super>h"]),
        after: Vec::new(),
    };
    let intent = default_intent();
    let text = encode_payload(&intent, std::slice::from_ref(&approval));
    let as_value = |text: &str| -> serde_json::Value {
        serde_json::from_str(text).expect("encoded payload is json")
    };
    let mut mutated = as_value(&text);
    mutated
        .as_object_mut()
        .expect("object")
        .insert("extra".to_owned(), serde_json::json!(0));
    assert!(
        parse_payload(&mutated.to_string()).is_err(),
        "unknown field"
    );
    let mut mutated = as_value(&text);
    mutated.as_object_mut().expect("object").remove("approvals");
    assert!(
        parse_payload(&mutated.to_string()).is_err(),
        "missing field"
    );
    let mut mutated = as_value(&text);
    mutated["version"] = serde_json::json!(PAYLOAD_VERSION + 1);
    assert!(
        parse_payload(&mutated.to_string()).is_err(),
        "wrong version"
    );
    let mut keep_os = intent.clone();
    keep_os.conflict_mode = ConflictMode::KeepOs;
    let text = encode_payload(&keep_os, std::slice::from_ref(&approval));
    assert!(parse_payload(&text).is_err(), "approvals under keep-os");
    assert!(parse_payload("not json").is_err(), "non-json");
}

#[test]
fn preview_is_read_only_and_strips_minimally() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    assert!(
        fixture.fake.set_calls().is_empty(),
        "preview wrote: {:?}",
        fixture.fake.set_calls()
    );
    assert!(plan.blockers.is_empty(), "blockers: {:?}", plan.blockers);
    assert!(plan.requires_confirmation);
    let clear = plan.host_mutations.iter().find_map(|m| match m {
        HostMutationKind::ClearForeign {
            holder_id,
            removed_chords,
            remaining_chords,
            ..
        } if holder_id.ends_with("/minimize") => {
            Some((removed_chords.clone(), remaining_chords.clone()))
        }
        _ => None,
    });
    assert_eq!(
        clear,
        Some((words(&["<Super>h"]), words(&["mystery-entry", "<Super>H"])))
    );
    assert!(
        fixture
            .fake
            .calls()
            .iter()
            .all(|c| !c.contains("tiling-assistant")),
        "non-allowlisted schema was scanned: {:?}",
        fixture.fake.calls()
    );
}

#[test]
fn execute_strips_unknowns_preserved_and_records_preimage() {
    let fixture = fixture();
    let intent = default_intent();
    let plan = fixture.backend.plan_apply(&intent).expect("plan");
    let outcome = fixture.backend.execute_apply(&plan).expect("execute");
    assert!(outcome.host_writes > 0);
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["mystery-entry", "<Super>H"])
    );
    assert_eq!(
        fixture.fake.value(MUTTER, "switch-windows"),
        words(&["<Alt>Tab"])
    );
    assert_eq!(
        fixture.fake.value(GNOME_SCHEMA_ID, "omnitiler-focus-left"),
        words(&["<Super>h", "<Super>Left"])
    );
    let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("ledger entry");
    assert_eq!(
        entry.original(),
        &words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    assert_eq!(
        entry.applied(),
        Some(&words(&["mystery-entry", "<Super>H"]))
    );
    assert_eq!(fixture.backend.load_current().expect("load"), intent);
    assert!(
        fixture
            .fake
            .payload_scalar()
            .contains(&format!("\"holder\":\"{WM}/minimize\""))
    );

    // Repeat Apply of the same intent is a zero-write no-op.
    fixture.fake.clear_calls();
    let plan2 = fixture.backend.plan_apply(&intent).expect("replan");
    assert!(plan2.host_mutations.is_empty());
    assert!(plan2.blockers.is_empty(), "blockers: {:?}", plan2.blockers);
    let outcome2 = fixture.backend.execute_apply(&plan2).expect("re-execute");
    assert_eq!(outcome2.host_writes, 0);
    assert!(fixture.fake.set_calls().is_empty());
}

#[test]
fn stale_preview_and_tampered_target_refuse_without_writes() {
    {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.fake.plant(WM, "minimize", &["<Super>h", "<Ctrl>x"]);
        fixture.fake.clear_calls();
        let error = fixture.backend.execute_apply(&plan).expect_err("stale");
        assert!(
            matches!(error, ShortcutBackendError::StaleSnapshot),
            "{error}"
        );
        assert!(fixture.fake.set_calls().is_empty());
    }

    let fixture = fixture();
    let mut tampered = fixture.backend.plan_apply(&default_intent()).expect("plan");
    tampered
        .target
        .bindings
        .get_mut(&ActionId::FocusLeft)
        .expect("focus-left")
        .push(chord("Primary+X"));
    fixture.fake.clear_calls();
    let error = fixture
        .backend
        .execute_apply(&tampered)
        .expect_err("tampered");
    assert!(
        matches!(error, ShortcutBackendError::StaleSnapshot),
        "{error}"
    );
    assert!(fixture.fake.set_calls().is_empty());
}

#[test]
fn digit_keysym_holders_are_detected_approved_applied_and_restored() {
    let fixture = fixture();
    // Stock holders: one chord with two holders, plus the shifted
    // send chord.
    fixture
        .fake
        .plant(SHELL, "switch-to-application-2", &["<Super>2"]);
    fixture
        .fake
        .plant(WM, "switch-to-workspace-2", &["<Super>2"]);
    fixture
        .fake
        .plant(WM, "move-to-workspace-2", &["<Shift><Super>2"]);

    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    assert!(plan.blockers.is_empty(), "blockers: {:?}", plan.blockers);
    assert!(plan.requires_confirmation, "digit strips need approval");

    let report = fixture
        .backend
        .probe_conflicts(&plan.target)
        .expect("probe");
    for label in [
        "switch to application 2",
        "switch to workspace 2",
        "move to workspace 2",
    ] {
        assert!(
            report
                .conflicts
                .iter()
                .any(|c| c.holder_label.contains(label)),
            "missing conflict for {label}: {:?}",
            report.conflicts
        );
    }

    let clear_for = |suffix: &str| {
        plan.host_mutations.iter().find_map(|m| match m {
            HostMutationKind::ClearForeign {
                holder_id,
                removed_chords,
                remaining_chords,
                ..
            } if holder_id.ends_with(suffix) => {
                Some((removed_chords.clone(), remaining_chords.clone()))
            }
            _ => None,
        })
    };
    assert_eq!(
        clear_for("/switch-to-application-2"),
        Some((words(&["<Super>2"]), words(&[])))
    );
    assert_eq!(
        clear_for("/switch-to-workspace-2"),
        Some((words(&["<Super>2"]), words(&[])))
    );
    assert_eq!(
        clear_for("/move-to-workspace-2"),
        Some((words(&["<Shift><Super>2"]), words(&[])))
    );
    // Preview is read-only.
    assert_eq!(
        fixture.fake.value(SHELL, "switch-to-application-2"),
        words(&["<Super>2"])
    );

    fixture.backend.execute_apply(&plan).expect("execute");
    assert_eq!(
        fixture.fake.value(SHELL, "switch-to-application-2"),
        words(&[])
    );
    assert_eq!(fixture.fake.value(WM, "switch-to-workspace-2"), words(&[]));
    assert_eq!(fixture.fake.value(WM, "move-to-workspace-2"), words(&[]));
    for (schema, key) in [
        (SHELL, "switch-to-application-2"),
        (WM, "switch-to-workspace-2"),
    ] {
        let entry = ledger_entry(&fixture, &format!("{schema}/{key}")).expect("ledger entry");
        assert_eq!(entry.original(), &words(&["<Super>2"]));
        assert_eq!(entry.applied(), Some(&words(&[])));
    }
    let payload = fixture.fake.payload_scalar();
    assert!(
        payload.contains(&format!("\"holder\":\"{SHELL}/switch-to-application-2\"")),
        "{payload}"
    );
    assert!(
        payload.contains(&format!("\"holder\":\"{WM}/switch-to-workspace-2\"")),
        "{payload}"
    );
    assert!(payload.contains("\"removed\":[\"<Super>2\"]"), "{payload}");

    let restore_plan = fixture.backend.plan_restore().expect("restore plan");
    fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("restore");
    assert_eq!(
        fixture.fake.value(SHELL, "switch-to-application-2"),
        words(&["<Super>2"])
    );
    assert_eq!(
        fixture.fake.value(WM, "switch-to-workspace-2"),
        words(&["<Super>2"])
    );
    assert_eq!(
        fixture.fake.value(WM, "move-to-workspace-2"),
        words(&["<Shift><Super>2"])
    );
    assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));
}

#[test]
fn digit_keysym_conflict_is_kept_not_stripped_under_keep_os() {
    let fixture = fixture();
    // No static rule covers Super+Shift+Digit2, so dropping the
    // default under KeepOs proves live digit detection.
    fixture
        .fake
        .plant(WM, "move-to-workspace-2", &["<Shift><Super>2"]);
    let keep = ShortcutSettings {
        conflict_mode: ConflictMode::KeepOs,
        ..default_intent()
    };
    let plan = fixture.backend.plan_apply(&keep).expect("plan");
    assert!(plan.target.chords(ActionId::WorkspaceSend2).is_empty());
    assert!(
        !plan.host_mutations.iter().any(|m| matches!(
            m,
            HostMutationKind::ClearForeign { holder_id, .. }
                if holder_id.ends_with("/move-to-workspace-2")
        )),
        "KeepOs must never strip: {:?}",
        plan.host_mutations
    );
}

#[test]
fn already_applied_holder_gains_digit_conflict_on_next_apply() {
    let fixture = fixture();
    fixture
        .fake
        .plant(WM, "minimize", &["<Super>h", "<Super>2", "mystery-entry"]);

    // First Apply with WorkspaceSelect2 unbound: only <Super>h is
    // stripped, the digit entry stays live on the owned holder.
    let mut first = default_intent();
    first
        .overrides
        .insert(ActionId::WorkspaceSelect2, Vec::new());
    let plan1 = fixture.backend.plan_apply(&first).expect("plan1");
    fixture.backend.execute_apply(&plan1).expect("execute1");
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>2", "mystery-entry"])
    );

    // Next Apply binds the digit again: the still-live entry is a
    // new conflict to strip, not a restore-first release.
    let plan2 = fixture
        .backend
        .plan_apply(&default_intent())
        .expect("plan2");
    assert!(plan2.blockers.is_empty(), "blockers: {:?}", plan2.blockers);
    let clear = plan2.host_mutations.iter().find_map(|m| match m {
        HostMutationKind::ClearForeign {
            holder_id,
            removed_chords,
            remaining_chords,
            ..
        } if holder_id.ends_with("/minimize") => {
            Some((removed_chords.clone(), remaining_chords.clone()))
        }
        _ => None,
    });
    assert_eq!(
        clear,
        Some((words(&["<Super>2"]), words(&["mystery-entry"])))
    );
    fixture.backend.execute_apply(&plan2).expect("execute2");
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["mystery-entry"])
    );
    let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
    assert_eq!(
        entry.original(),
        &words(&["<Super>h", "<Super>2", "mystery-entry"])
    );
    assert_eq!(entry.applied(), Some(&words(&["mystery-entry"])));

    let restore_plan = fixture.backend.plan_restore().expect("restore plan");
    fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("restore");
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "<Super>2", "mystery-entry"])
    );
}

#[test]
fn escalating_strip_is_allowed_and_first_touch_original_survives() {
    let fixture = fixture();
    let mut first = default_intent();
    first.overrides.insert(ActionId::FocusDown, Vec::new());
    let plan1 = fixture.backend.plan_apply(&first).expect("plan1");
    fixture.backend.execute_apply(&plan1).expect("execute1");
    assert_eq!(
        fixture.fake.value(MUTTER, "switch-windows"),
        words(&["<Alt>Tab", "<Super>j"])
    );

    let mut second = default_intent();
    second
        .overrides
        .insert(ActionId::FocusDown, vec![chord("Primary+J")]);
    let plan2 = fixture.backend.plan_apply(&second).expect("plan2");
    assert!(plan2.blockers.is_empty(), "blockers: {:?}", plan2.blockers);
    fixture.backend.execute_apply(&plan2).expect("execute2");
    assert_eq!(
        fixture.fake.value(MUTTER, "switch-windows"),
        words(&["<Alt>Tab"])
    );
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["mystery-entry", "<Super>H"])
    );
    let entry = ledger_entry(&fixture, &format!("{MUTTER}/switch-windows")).expect("entry");
    assert_eq!(entry.original(), &words(&["<Alt>Tab", "<Super>j"]));
}

#[test]
fn releasing_owned_strip_blocks_until_explicit_restore() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");

    let mut released = default_intent();
    released.overrides.insert(ActionId::FocusLeft, Vec::new());
    let plan2 = fixture.backend.plan_apply(&released).expect("plan2");
    assert!(
        plan2
            .blockers
            .iter()
            .any(|b| b.holder_label.contains("minimize")
                && b.consequence.contains("Run Restore first")),
        "blockers: {:?}",
        plan2.blockers
    );
    let restore_first = plan2
        .blockers
        .iter()
        .find(|b| b.holder_label.contains("minimize"))
        .expect("restore-first blocker");
    assert_eq!(
        restore_first.remediation,
        HostConflictRemediation::RestoreFirst
    );
    assert!(restore_first.offers_restore());
    assert!(plan2.offers_restore());
    fixture.fake.clear_calls();
    assert!(fixture.backend.execute_apply(&plan2).is_err());
    assert!(fixture.fake.set_calls().is_empty());

    let restore_plan = fixture.backend.plan_restore().expect("restore plan");
    assert!(
        restore_plan
            .entries
            .iter()
            .any(|e| e.0.contains("minimize"))
    );
    fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("restore");
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));

    let plan3 = fixture.backend.plan_apply(&released).expect("plan3");
    assert!(plan3.blockers.is_empty(), "blockers: {:?}", plan3.blockers);
    fixture.backend.execute_apply(&plan3).expect("execute3");
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
}

#[test]
fn keep_os_never_strips_and_blocks_conflicting_explicit_override() {
    let fixture = fixture();
    let keep = ShortcutSettings {
        conflict_mode: ConflictMode::KeepOs,
        ..default_intent()
    };
    let plan = fixture.backend.plan_apply(&keep).expect("plan");
    assert!(plan.host_mutations.is_empty());
    assert!(plan.blockers.is_empty(), "blockers: {:?}", plan.blockers);
    // Both Cosmic FocusLeft defaults drop under KeepOs: Primary+H
    // (static Drop + live holder) and Primary+Left (static Drop).
    assert!(plan.target.chords(ActionId::FocusLeft).is_empty());
    fixture.backend.execute_apply(&plan).expect("execute");
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    assert_eq!(
        fixture.backend.load_current().expect("load").conflict_mode,
        ConflictMode::KeepOs
    );

    let mut explicit = keep.clone();
    explicit
        .overrides
        .insert(ActionId::FocusLeft, vec![chord("Primary+H")]);
    let plan2 = fixture.backend.plan_apply(&explicit).expect("plan2");
    assert!(
        plan2
            .blockers
            .iter()
            .any(|b| b.consequence.contains("Keep OS is on")),
        "blockers: {:?}",
        plan2.blockers
    );
    assert!(plan2.host_mutations.is_empty());
}

#[test]
fn fresh_keep_os_explicit_collision_offers_no_restore() {
    let fixture = fixture();
    // Nothing applied yet: the ledger is empty, so a Restore preview
    // has nothing to revert or revoke.
    let restore_plan = fixture.backend.plan_restore().expect("fresh restore plan");
    assert!(
        restore_plan.entries.is_empty(),
        "fresh restore preview must be empty: {:?}",
        restore_plan.entries
    );

    let mut explicit = ShortcutSettings {
        conflict_mode: ConflictMode::KeepOs,
        ..default_intent()
    };
    explicit
        .overrides
        .insert(ActionId::FocusLeft, vec![chord("Primary+H")]);
    let plan = fixture
        .backend
        .plan_apply(&explicit)
        .expect("fresh KeepOs explicit plan");
    let blocker = plan
        .blockers
        .iter()
        .find(|b| b.consequence.contains("Keep OS is on"))
        .expect("fresh KeepOs blocker");
    assert!(
        !blocker.consequence.contains("Restore"),
        "fresh collision must not advise Restore: {}",
        blocker.consequence
    );
    assert!(
        blocker.consequence.contains("Override OS")
            && blocker.consequence.contains("choose another chord"),
        "fresh collision must offer Override OS or another chord: {}",
        blocker.consequence
    );
    assert_eq!(blocker.remediation, HostConflictRemediation::ChangeBinding);
    assert!(!blocker.offers_restore());
    assert!(!plan.offers_restore());
}

#[test]
fn duplicate_blocker_does_not_offer_restore() {
    let fixture = fixture();
    let mut duplicate = default_intent();
    duplicate
        .overrides
        .insert(ActionId::FocusLeft, vec![chord("Primary+H")]);
    duplicate
        .overrides
        .insert(ActionId::FocusRight, vec![chord("Primary+H")]);
    let plan = fixture
        .backend
        .plan_apply(&duplicate)
        .expect("duplicate plan");
    let dup = plan
        .blockers
        .iter()
        .find(|b| b.consequence.contains("Duplicate binding"))
        .expect("duplicate blocker");
    assert!(dup.is_blocker());
    assert_eq!(dup.remediation, HostConflictRemediation::ChangeBinding);
    assert!(!dup.offers_restore());
    assert!(!plan.offers_restore());
}

#[test]
fn conditional_restore_preserves_external_edits_and_revokes_approvals() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    fixture.fake.plant(WM, "minimize", &["custom-edit"]);

    // B1 boundary: the ledger-derived strip no longer counts over
    // drift, but the saved approval still enforces one explicit
    // Restore revocation before a release may proceed.
    let mut released_before_restore = default_intent();
    released_before_restore
        .overrides
        .insert(ActionId::FocusLeft, Vec::new());
    let blocked_before_restore = fixture
        .backend
        .plan_apply(&released_before_restore)
        .expect("release plan before conditional restore");
    assert!(
        blocked_before_restore.blockers.iter().any(|b| {
            b.holder_label.contains("minimize") && b.consequence.contains("Run Restore first")
        }),
        "saved approval must still block a release over drift until revoked: {:?}",
        blocked_before_restore.blockers
    );

    let restore_plan = fixture.backend.plan_restore().expect("restore plan");
    assert!(restore_plan.entries.iter().any(|row| {
        row.0.starts_with("Revoke saved shortcut approval for ") && row.0.contains("minimize")
    }));
    assert!(
        restore_plan
            .preserved_external_edits
            .iter()
            .any(|p| p.contains("minimize")),
        "preserved: {:?}",
        restore_plan.preserved_external_edits
    );
    let restore_outcome = fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("restore");
    assert_eq!(
        restore_outcome.summary,
        "Restored 1 host binding(s); preserved 1 external edit(s). Saved shortcut approvals were revoked."
    );
    assert_eq!(fixture.fake.value(WM, "minimize"), words(&["custom-edit"]));
    assert_eq!(
        fixture.fake.value(MUTTER, "switch-windows"),
        words(&["<Alt>Tab", "<Super>j"])
    );
    assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_some());
    assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));

    // Preserved drift must not re-block a later release: neither
    // KeepOs nor unbinding the stripped action may raise
    // restore-first over the drifted holder. (Drift overwrite
    // protection still applies only when a plan would strip a
    // chord actually present in the drifted value.)
    let keep = ShortcutSettings {
        conflict_mode: ConflictMode::KeepOs,
        ..default_intent()
    };
    let keep_plan = fixture
        .backend
        .plan_apply(&keep)
        .expect("keep-os plan after conditional restore");
    assert!(
        keep_plan.blockers.is_empty(),
        "keep-os blockers over preserved drift: {:?}",
        keep_plan.blockers
    );
    fixture
        .backend
        .execute_apply(&keep_plan)
        .expect("keep-os execute after conditional restore");

    let mut released = default_intent();
    released.overrides.insert(ActionId::FocusLeft, Vec::new());
    let released_plan = fixture
        .backend
        .plan_apply(&released)
        .expect("unbinding plan after conditional restore");
    assert!(
        released_plan.blockers.is_empty(),
        "unbinding blockers over preserved drift: {:?}",
        released_plan.blockers
    );
    fixture
        .backend
        .execute_apply(&released_plan)
        .expect("unbinding execute after conditional restore");
    assert_eq!(fixture.fake.value(WM, "minimize"), words(&["custom-edit"]));
    assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_some());
    assert!(
        !fixture
            .fake
            .payload_scalar()
            .contains(&format!("\"holder\":\"{WM}/minimize\"")),
        "preserved drift must not re-mint a strip approval: {}",
        fixture.fake.payload_scalar()
    );
}

#[test]
fn disable_then_reapply_restores_exact_strips_and_respects_gate_and_drift() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");

    // Disable: automatic restore returns originals, approvals stay.
    auto_restore(&fixture);
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    assert!(
        fixture
            .fake
            .payload_scalar()
            .contains(&format!("\"holder\":\"{WM}/minimize\""))
    );

    let gated = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| false,
    );
    assert!(matches!(gated, Err(ShortcutLedgerError::OwnershipRefused)));
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );

    let outcome = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
    )
    .expect("reapply");
    assert_eq!(
        outcome.applied,
        vec![format!("{WM}/minimize"), format!("{MUTTER}/switch-windows")]
    );
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["mystery-entry", "<Super>H"])
    );
    let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
    assert_eq!(
        entry.original(),
        &words(&["<Super>h", "mystery-entry", "<Super>H"])
    );

    // Second reapply is already-applied, not a no-op adoption.
    let outcome2 = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
    )
    .expect("reapply2");
    assert!(outcome2.applied.is_empty());
    assert_eq!(outcome2.already_applied.len(), 2);

    // Drift after another disable is preserved, never adopted.
    auto_restore(&fixture);
    fixture.fake.plant(WM, "minimize", &["drift"]);
    let outcome3 = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
    )
    .expect("reapply3");
    assert_eq!(outcome3.preserved_drift, vec![format!("{WM}/minimize")]);
    assert_eq!(fixture.fake.value(WM, "minimize"), words(&["drift"]));
    assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_none());
}

#[test]
fn duplicates_and_super_l_are_blockers_and_never_stripped() {
    let fixture = fixture();
    fixture.fake.plant(WM, "lock-screen", &["<Super>l"]);
    let mut intent = default_intent();
    intent
        .overrides
        .insert(ActionId::FocusRight, vec![chord("Primary+L")]);
    intent
        .overrides
        .insert(ActionId::FocusLeft, vec![chord("Primary+H")]);
    intent
        .overrides
        .insert(ActionId::FocusDown, vec![chord("Primary+H")]);
    let plan = fixture.backend.plan_apply(&intent).expect("plan");
    assert!(
        plan.blockers
            .iter()
            .any(|b| b.severity == ConflictSeverity::Blocker && b.chord == chord("Primary+L")),
        "blockers: {:?}",
        plan.blockers
    );
    assert!(
        plan.blockers
            .iter()
            .any(|b| b.consequence.to_lowercase().contains("duplicate")),
        "blockers: {:?}",
        plan.blockers
    );
    assert!(
        plan.host_mutations.iter().all(|m| match m {
            HostMutationKind::ClearForeign { holder_id, .. } => !holder_id.contains("lock-screen"),
            _ => true,
        }),
        "mutations: {:?}",
        plan.host_mutations
    );
    fixture.fake.clear_calls();
    assert!(fixture.backend.execute_apply(&plan).is_err());
    assert!(fixture.fake.set_calls().is_empty());
}

#[test]
fn empty_and_noop_paths_touch_nothing() {
    let fixture = fixture();
    let current = fixture.backend.load_current().expect("load");
    assert_eq!(current.primary_modifier, PrimaryModifierRole::Super);
    assert_eq!(current.conflict_mode, ConflictMode::OverrideOs);
    assert!(current.overrides.is_empty());

    let restore_plan = fixture.backend.plan_restore().expect("restore plan");
    assert!(restore_plan.entries.is_empty());
    assert!(restore_plan.preserved_external_edits.is_empty());
    fixture.fake.clear_calls();
    let outcome = fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("restore");
    assert_eq!(outcome.host_writes, 0);
    let uninstall = fixture
        .backend
        .restore_all_for_uninstall()
        .expect("uninstall");
    assert_eq!(uninstall.host_writes, 0);
    assert!(fixture.fake.set_calls().is_empty());

    // An already-superseded gate stops before the payload
    // pre-read: nothing approved, but no I/O either.
    fixture.fake.clear_calls();
    let gated = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| false,
    );
    assert!(matches!(gated, Err(ShortcutLedgerError::OwnershipRefused)));
    assert!(
        fixture.fake.calls().is_empty(),
        "stale gate must not read the payload: {:?}",
        fixture.fake.calls()
    );
    assert!(fixture.fake.set_calls().is_empty());

    let outcome = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
    )
    .expect("open-gate reapply with no approvals");
    assert_eq!(outcome, ReapplyOutcome::default());
    assert!(fixture.fake.set_calls().is_empty());
}

#[test]
fn reapply_loses_to_revoke_that_lands_while_waiting_on_lock() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    auto_restore(&fixture);
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    let fake = fixture.fake.clone();
    let outcome = reapply_inner(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
        &|| {
            // An explicit Restore revokes the approvals while this
            // reapply is waiting between pre-read and lock read.
            let intent = default_intent();
            fake.scalars.lock().expect("scalars").insert(
                (
                    GNOME_SCHEMA_ID.to_owned(),
                    SHORTCUT_BACKEND_STATE_KEY.to_owned(),
                ),
                encode_payload(&intent, &[]),
            );
        },
    )
    .expect("reapply");
    assert_eq!(outcome, ReapplyOutcome::default());
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_none());
}

#[test]
fn reapply_stale_gate_performs_no_io_or_ledger_open() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    auto_restore(&fixture);
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    fixture.fake.clear_calls();
    let gated = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| false,
    );
    assert!(matches!(gated, Err(ShortcutLedgerError::OwnershipRefused)));
    assert!(
        fixture.fake.calls().is_empty(),
        "already-stale gate must not read the payload: {:?}",
        fixture.fake.calls()
    );
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_none());
}

#[test]
fn reapply_entry_stale_gate_refuses_before_discovery() {
    // The production entry itself: an already-superseded gate
    // must refuse before any D-Bus discovery, schema probe, or
    // payload read. The ledger path is a scratch file that must
    // not gain a lock sibling or ledger content.
    let dir = tempfile::tempdir().expect("tempdir");
    let ledger_path = dir.path().join("gnome-shortcut-preimage.json");
    let refused = reapply_shortcuts_at_fenced(&ledger_path, &|| false);
    assert!(
        matches!(refused, Err(ShortcutLedgerError::OwnershipRefused)),
        "got {refused:?}"
    );
    assert!(
        !ledger_path.exists(),
        "stale entry must not create the ledger"
    );
    assert!(
        !super::super::shortcut_ledger::shortcut_ledger_lock_path(&ledger_path).exists(),
        "stale entry must not open the ledger lock"
    );
}

#[test]
fn reapply_gate_loss_between_steps_stops_before_next_holder() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    auto_restore(&fixture);
    fixture.fake.clear_calls();
    // Cancellation is an event on the fake, not a check count:
    // ownership is lost once the first holder's native write
    // has landed, so the loop-top gate for the second holder
    // refuses before its foreign read.
    let fake = fixture.fake.clone();
    let gate = move || !fake.has_set_event(WM, "minimize");
    let refused = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &gate,
    );
    assert!(
        matches!(refused, Err(ShortcutLedgerError::OwnershipRefused)),
        "reapply after gate loss: {refused:?}"
    );
    assert_eq!(
        fixture
            .fake
            .calls()
            .iter()
            .filter(|call| call.starts_with(&format!("get {MUTTER} switch-windows")))
            .count(),
        0,
        "second holder must not be read after gate loss: {:?}",
        fixture.fake.calls()
    );
    assert_eq!(
        fixture
            .fake
            .calls()
            .iter()
            .filter(|call| call.starts_with(&format!("get {WM} minimize")))
            .count(),
        3,
        "first holder fresh reads (apply_one plus verified set) complete before cancellation: {:?}",
        fixture.fake.calls()
    );
    assert_eq!(
        fixture
            .fake
            .calls()
            .iter()
            .filter(|call| call.as_str() == format!("list-recursively {MUTTER}").as_str())
            .count(),
        0,
        "second holder schema must not be snapshotted after gate loss: {:?}",
        fixture.fake.calls()
    );
    assert_eq!(fixture.fake.set_calls_for(WM, "minimize").len(), 1);
    assert!(
        fixture
            .fake
            .set_calls_for(MUTTER, "switch-windows")
            .is_empty()
    );
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["mystery-entry", "<Super>H"])
    );
    assert_eq!(
        fixture.fake.value(MUTTER, "switch-windows"),
        words(&["<Alt>Tab", "<Super>j"])
    );
}

#[test]
fn reapply_gate_loss_before_settle_leaves_entry_pending() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    auto_restore(&fixture);
    // Seed a crash-pending entry whose intended (the saved after)
    // value the host already holds.
    {
        let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
            fixture.ledger_path.clone(),
        )
        .expect("seed open");
        ledger
            .prepare(
                format!("{WM}/minimize"),
                words(&["<Super>h", "mystery-entry", "<Super>H"]),
                words(&["mystery-entry", "<Super>H"]),
            )
            .expect("seed pending");
    }
    fixture
        .fake
        .plant(WM, "minimize", &["mystery-entry", "<Super>H"]);
    fixture.fake.clear_calls();
    // Cancellation is keyed to a fake event, not a check count:
    // the gate holds through the outer boundaries and the
    // loop-top check, and closes once the first holder's
    // foreign read has landed, so the gate immediately before
    // the settle write refuses and the entry stays pending.
    let fake = fixture.fake.clone();
    let gate = move || {
        !fake
            .calls()
            .iter()
            .any(|call| call.starts_with(&format!("get {WM} minimize")))
    };
    let refused = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &gate,
    );
    assert!(
        matches!(refused, Err(ShortcutLedgerError::OwnershipRefused)),
        "reapply after gate loss: {refused:?}"
    );
    assert!(fixture.fake.set_calls().is_empty());
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["mystery-entry", "<Super>H"])
    );
    let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
    assert_eq!(
        entry.pending_intended().cloned(),
        Some(words(&["mystery-entry", "<Super>H"]))
    );
    assert_eq!(entry.applied(), None);
}

#[test]
fn reapply_settled_same_schema_holders_use_one_snapshot_and_no_writes() {
    // Steady state: two settled holders of one foreign schema are
    // classified from a single operation-local `list-recursively`
    // snapshot (approval order preserved), with no per-key reads,
    // no native sets and no ledger publishes.
    let fixture = fixture();
    let second_key = "second-holder";
    let approvals = vec![
        Approval {
            holder: format!("{WM}/minimize"),
            action: ActionId::FocusLeft,
            removed: words(&["<Super>h"]),
            before: words(&["<Super>h", "mystery-entry", "<Super>H"]),
            after: words(&["mystery-entry", "<Super>H"]),
        },
        Approval {
            holder: format!("{WM}/{second_key}"),
            action: ActionId::FocusDown,
            removed: words(&["<Super>j"]),
            before: words(&["<Super>j", "keep"]),
            after: words(&["keep"]),
        },
    ];
    fixture
        .fake
        .plant(WM, "minimize", &["mystery-entry", "<Super>H"]);
    fixture.fake.plant(WM, second_key, &["keep"]);
    fixture.fake.scalars.lock().expect("scalars").insert(
        (
            GNOME_SCHEMA_ID.to_owned(),
            SHORTCUT_BACKEND_STATE_KEY.to_owned(),
        ),
        encode_payload(&default_intent(), &approvals),
    );
    {
        let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
            fixture.ledger_path.clone(),
        )
        .expect("seed open");
        for approval in &approvals {
            ledger
                .prepare(
                    approval.holder.clone(),
                    approval.before.clone(),
                    approval.after.clone(),
                )
                .expect("seed prepare");
            ledger
                .record_applied(&approval.holder, approval.after.clone())
                .expect("seed applied");
        }
    }
    let ledger_before = std::fs::read(&fixture.ledger_path).expect("ledger bytes");
    fixture.fake.clear_calls();
    let outcome = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
    )
    .expect("reapply");
    assert_eq!(
        outcome.already_applied,
        vec![format!("{WM}/minimize"), format!("{WM}/{second_key}")]
    );
    assert!(outcome.applied.is_empty() && outcome.preserved_drift.is_empty());
    let calls = fixture.fake.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.as_str() == format!("list-recursively {WM}").as_str())
            .count(),
        1,
        "one snapshot for the shared schema: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .all(|call| !call.starts_with(&format!("get {WM} "))),
        "settled holders need no per-key reads: {calls:?}"
    );
    assert!(
        fixture.fake.set_calls().is_empty(),
        "settled reapply must not set: {:?}",
        fixture.fake.set_calls()
    );
    assert_eq!(
        std::fs::read(&fixture.ledger_path).expect("ledger bytes after"),
        ledger_before,
        "settled reapply must not publish the ledger"
    );
}

#[test]
fn reapply_duplicate_holder_sees_written_host_not_stale_snapshot() {
    // A duplicate approved holder repeats after the first approval's
    // native write landed: it must classify against the updated
    // host (already applied), not the stale schema snapshot taken
    // before the write, and must not write a second time.
    let fixture = fixture();
    let approval = Approval {
        holder: format!("{WM}/minimize"),
        action: ActionId::FocusLeft,
        removed: words(&["<Super>h"]),
        before: words(&["<Super>h", "mystery-entry", "<Super>H"]),
        after: words(&["mystery-entry", "<Super>H"]),
    };
    fixture
        .fake
        .plant(WM, "minimize", &["<Super>h", "mystery-entry", "<Super>H"]);
    fixture.fake.scalars.lock().expect("scalars").insert(
        (
            GNOME_SCHEMA_ID.to_owned(),
            SHORTCUT_BACKEND_STATE_KEY.to_owned(),
        ),
        encode_payload(&default_intent(), &[approval.clone(), approval.clone()]),
    );
    fixture.fake.clear_calls();
    let outcome = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
    )
    .expect("reapply with duplicate holder");
    assert_eq!(outcome.applied, vec![format!("{WM}/minimize")]);
    assert_eq!(
        outcome.already_applied,
        vec![format!("{WM}/minimize")],
        "repeat must see the written host value: {outcome:?}"
    );
    assert!(outcome.preserved_drift.is_empty());
    assert_eq!(
        fixture.fake.set_calls_for(WM, "minimize").len(),
        1,
        "duplicate must not write twice: {:?}",
        fixture.fake.calls()
    );
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["mystery-entry", "<Super>H"])
    );
}

#[test]
fn reapply_with_preloaded_empty_payload_performs_no_io() {
    // The empty path: the candidate snapshot already proved there
    // are no approvals, so the preloaded reapply opens no ledger
    // and runs no further command at all.
    let fixture = fixture();
    fixture.fake.clear_calls();
    let outcome = reapply_with_preloaded_payload(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
        "",
    )
    .expect("preloaded reapply");
    assert_eq!(outcome, ReapplyOutcome::default());
    assert!(
        fixture.fake.calls().is_empty(),
        "empty preloaded path must run no commands: {:?}",
        fixture.fake.calls()
    );
    assert!(!fixture.ledger_path.exists());
}

#[test]
fn reapply_gate_loss_during_snapshot_refuses_before_settle_read_or_publish() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    auto_restore(&fixture);
    // Crash-pending entry at the saved after value, host already there.
    {
        let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
            fixture.ledger_path.clone(),
        )
        .expect("seed open");
        ledger
            .prepare(
                format!("{WM}/minimize"),
                words(&["<Super>h", "mystery-entry", "<Super>H"]),
                words(&["mystery-entry", "<Super>H"]),
            )
            .expect("seed pending");
    }
    fixture
        .fake
        .plant(WM, "minimize", &["mystery-entry", "<Super>H"]);
    fixture.fake.clear_calls();
    let ledger_before = std::fs::read(&fixture.ledger_path).expect("ledger bytes");
    // Ownership is lost while the schema snapshot is in flight: the
    // gate must be rechecked immediately before the settlement's
    // fresh per-key read, so that read is never dispatched and the
    // pending entry is neither settled nor published.
    let fake = fixture.fake.clone();
    let gate = move || {
        !fake
            .calls()
            .iter()
            .any(|call| call.as_str() == format!("list-recursively {WM}").as_str())
    };
    let refused = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &gate,
    );
    assert!(
        matches!(refused, Err(ShortcutLedgerError::OwnershipRefused)),
        "reapply after gate loss during snapshot: {refused:?}"
    );
    assert_eq!(
        fixture
            .fake
            .calls()
            .iter()
            .filter(|call| call.starts_with(&format!("get {WM} minimize")))
            .count(),
        0,
        "settlement fresh read must not dispatch after gate loss: {:?}",
        fixture.fake.calls()
    );
    assert!(fixture.fake.set_calls().is_empty());
    assert_eq!(
        std::fs::read(&fixture.ledger_path).expect("ledger bytes after"),
        ledger_before,
        "pending entry must not be published after gate loss"
    );
    assert_eq!(
        ledger_entry(&fixture, &format!("{WM}/minimize"))
            .expect("entry")
            .pending_intended()
            .cloned(),
        Some(words(&["mystery-entry", "<Super>H"]))
    );
}

#[test]
fn reapply_preserves_owned_side_value_that_is_neither_before_nor_after() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    // Move the owned ledger value to a third value the entry owns
    // but which is neither the saved before nor after.
    {
        let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
            fixture.ledger_path.clone(),
        )
        .expect("seed open");
        let key = format!("{WM}/minimize");
        let after = words(&["mystery-entry", "<Super>H"]);
        ledger
            .prepare(key.clone(), after, words(&["owned-other"]))
            .expect("seed prepare");
        ledger
            .record_applied(&key, words(&["owned-other"]))
            .expect("seed applied");
    }
    fixture.fake.plant(WM, "minimize", &["owned-other"]);
    let outcome = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
    )
    .expect("reapply");
    assert!(
        outcome
            .preserved_drift
            .iter()
            .any(|k| k == &format!("{WM}/minimize")),
        "outcome: {outcome:?}"
    );
    assert_eq!(fixture.fake.value(WM, "minimize"), words(&["owned-other"]));
}

#[test]
fn reapply_applies_from_pending_before_under_saved_before_proof() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    auto_restore(&fixture);
    // Seed a crash-pending entry: host still at pending_before,
    // which is exactly the saved before value.
    {
        let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
            fixture.ledger_path.clone(),
        )
        .expect("seed open");
        ledger
            .prepare(
                format!("{WM}/minimize"),
                words(&["<Super>h", "mystery-entry", "<Super>H"]),
                words(&["mystery-entry", "<Super>H"]),
            )
            .expect("seed pending");
    }
    let outcome = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
    )
    .expect("reapply");
    assert!(
        outcome
            .applied
            .iter()
            .any(|k| k == &format!("{WM}/minimize")),
        "outcome: {outcome:?}"
    );
    assert_eq!(
        ledger_entry(&fixture, &format!("{WM}/minimize"))
            .expect("entry")
            .applied(),
        Some(&words(&["mystery-entry", "<Super>H"]))
    );
}

#[test]
fn disable_blocks_release_apply_until_approval_only_restore() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");

    // Disable: automatic restore returns the originals and drops
    // the ledger entries, but the saved approvals remain.
    auto_restore(&fixture);
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_none());
    assert!(
        fixture
            .fake
            .payload_scalar()
            .contains(&format!("\"holder\":\"{WM}/minimize\""))
    );

    // Releasing the stripped chord is still blocked restore-first.
    let mut released = default_intent();
    released.overrides.insert(ActionId::FocusLeft, Vec::new());
    let blocked = fixture.backend.plan_apply(&released).expect("blocked plan");
    assert!(
        blocked
            .blockers
            .iter()
            .any(|b| b.holder_label.contains("minimize")
                && b.consequence.contains("Run Restore first")),
        "blockers: {:?}",
        blocked.blockers
    );
    fixture.fake.clear_calls();
    assert!(fixture.backend.execute_apply(&blocked).is_err());
    assert!(fixture.fake.set_calls().is_empty());

    // The ledger is empty, so the Restore preview must still be
    // non-empty: it offers revoking the saved approvals.
    let restore_plan = fixture.backend.plan_restore().expect("restore plan");
    assert!(
        !restore_plan.entries.is_empty(),
        "approval-only restore preview must be non-empty: preserved={:?}",
        restore_plan.preserved_external_edits
    );
    assert!(
        restore_plan
            .entries
            .iter()
            .any(|e| e.0.contains("minimize")),
        "preview entries: {:?}",
        restore_plan.entries
    );

    let outcome = fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("approval-only restore");
    assert_eq!(outcome.applied_actions, 0);
    assert_eq!(outcome.host_writes, 1);
    assert_eq!(
        outcome.summary,
        "Revoked saved shortcut approvals; nothing else to restore."
    );
    assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));

    // The released Apply now succeeds without touching the holder.
    let plan3 = fixture
        .backend
        .plan_apply(&released)
        .expect("plan after restore");
    assert!(
        plan3.blockers.is_empty(),
        "blockers after approval-only restore: {:?}",
        plan3.blockers
    );
    fixture
        .backend
        .execute_apply(&plan3)
        .expect("execute after restore");
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
}

#[test]
fn restore_preview_rejects_corrupt_saved_payload() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    fixture.fake.scalars.lock().expect("scalars").insert(
        (
            GNOME_SCHEMA_ID.to_owned(),
            SHORTCUT_BACKEND_STATE_KEY.to_owned(),
        ),
        "not json".to_owned(),
    );
    fixture.fake.clear_calls();
    let error = fixture
        .backend
        .plan_restore()
        .expect_err("corrupt payload must fail the restore preview");
    assert!(!error.to_string().is_empty());
    assert!(
        fixture.fake.set_calls().is_empty(),
        "preview wrote: {:?}",
        fixture.fake.set_calls()
    );
}

#[test]
fn uninstall_restores_nonempty_ledger_and_reports_approval_revocation() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_some());
    let outcome = fixture
        .backend
        .restore_all_for_uninstall()
        .expect("uninstall");
    assert_eq!(outcome.host_writes, 3);
    assert_eq!(
        outcome.summary,
        "Restored 2 host binding(s); preserved 0 external edit(s). Saved shortcut approvals were revoked."
    );
    assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    assert_eq!(
        fixture.fake.value(MUTTER, "switch-windows"),
        words(&["<Alt>Tab", "<Super>j"])
    );
}

#[test]
fn uninstall_restores_ledger_despite_corrupt_or_missing_own_state() {
    // Corrupt own payload: the valid non-empty ledger decides.
    {
        let fixture = fixture();
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        fixture.backend.execute_apply(&plan).expect("execute");
        fixture.fake.scalars.lock().expect("scalars").insert(
            (
                GNOME_SCHEMA_ID.to_owned(),
                SHORTCUT_BACKEND_STATE_KEY.to_owned(),
            ),
            "not json".to_owned(),
        );
        let outcome = fixture
            .backend
            .restore_all_for_uninstall()
            .expect("uninstall despite corrupt own payload");
        assert_eq!(
            outcome.summary,
            "Restored 2 host binding(s); preserved 0 external edit(s)."
        );
        assert_eq!(
            fixture.fake.value(WM, "minimize"),
            words(&["<Super>h", "mystery-entry", "<Super>H"])
        );
        assert_eq!(
            fixture.fake.value(MUTTER, "switch-windows"),
            words(&["<Alt>Tab", "<Super>j"])
        );
    }

    // Missing own state (the saved-payload key reads back as a
    // non-payload): the valid non-empty ledger still decides.
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    fixture.fake.scalars.lock().expect("scalars").remove(&(
        GNOME_SCHEMA_ID.to_owned(),
        SHORTCUT_BACKEND_STATE_KEY.to_owned(),
    ));
    let outcome = fixture
        .backend
        .restore_all_for_uninstall()
        .expect("uninstall despite missing own state");
    assert_eq!(
        outcome.summary,
        "Restored 2 host binding(s); preserved 0 external edit(s)."
    );
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
}

#[test]
fn missing_schema_approval_blocks_release_until_restore() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    // The stock schema holding the approved strip disappears from
    // the live schema list.
    fixture
        .fake
        .avail
        .lock()
        .expect("avail")
        .retain(|schema| schema != WM);

    let mut released = default_intent();
    released.overrides.insert(ActionId::FocusLeft, Vec::new());
    let blocked = fixture.backend.plan_apply(&released).expect("blocked plan");
    assert!(
        blocked
            .blockers
            .iter()
            .any(|b| b.holder_label.contains("minimize")
                && b.consequence.contains("will not be released silently")),
        "missing-schema release must block truthfully: {:?}",
        blocked.blockers
    );
    fixture.fake.clear_calls();
    assert!(fixture.backend.execute_apply(&blocked).is_err());
    assert!(fixture.fake.set_calls().is_empty());
    assert!(
        fixture
            .fake
            .payload_scalar()
            .contains(&format!("\"holder\":\"{WM}/minimize\"")),
        "approval must not disappear on a blocked apply"
    );

    // Recovery stays reachable through an explicit Restore.
    let restore_plan = fixture.backend.plan_restore().expect("restore plan");
    assert!(
        restore_plan
            .entries
            .iter()
            .any(|e| e.0.contains("minimize")),
        "preview entries: {:?}",
        restore_plan.entries
    );
    fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("restore");
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
    let released_plan = fixture
        .backend
        .plan_apply(&released)
        .expect("released plan after restore");
    assert!(
        released_plan.blockers.is_empty(),
        "blockers after restore: {:?}",
        released_plan.blockers
    );
    fixture
        .backend
        .execute_apply(&released_plan)
        .expect("released execute after restore");
}

#[test]
fn missing_schema_approval_is_carried_over_when_strip_still_desired() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    fixture
        .fake
        .avail
        .lock()
        .expect("avail")
        .retain(|schema| schema != WM);

    // The same intent still wants the strip, so the saved
    // approval is preserved verbatim instead of silently dropped
    // because its holder is absent from the live inventory.
    let replan = fixture
        .backend
        .plan_apply(&default_intent())
        .expect("replan");
    assert!(
        replan.blockers.is_empty(),
        "blockers: {:?}",
        replan.blockers
    );
    fixture.backend.execute_apply(&replan).expect("re-execute");
    assert!(
        fixture
            .fake
            .payload_scalar()
            .contains(&format!("\"holder\":\"{WM}/minimize\"")),
        "approval for the unavailable holder must be carried over: {}",
        fixture.fake.payload_scalar()
    );
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["mystery-entry", "<Super>H"])
    );
}

#[test]
fn pending_entry_settles_only_when_host_already_holds_intended() {
    // Crash after the host write landed but before settling: the
    // next Apply finds the host at the pending intended value and
    // settles without another native write to that holder.
    {
        let fixture = fixture();
        {
            let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
                fixture.ledger_path.clone(),
            )
            .expect("seed open");
            ledger
                .prepare(
                    format!("{WM}/minimize"),
                    words(&["<Super>h", "mystery-entry", "<Super>H"]),
                    words(&["mystery-entry", "<Super>H"]),
                )
                .expect("seed pending");
        }
        fixture
            .fake
            .plant(WM, "minimize", &["mystery-entry", "<Super>H"]);
        let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
        assert!(plan.blockers.is_empty(), "blockers: {:?}", plan.blockers);
        fixture.fake.clear_calls();
        fixture.backend.execute_apply(&plan).expect("execute");
        let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
        assert_eq!(
            entry.applied().cloned(),
            Some(words(&["mystery-entry", "<Super>H"]))
        );
        assert_eq!(entry.pending_intended(), None);
        assert_eq!(entry.pending_before(), None);
        assert!(
            fixture
                .fake
                .set_calls()
                .iter()
                .all(|call| !call.starts_with(&format!("set {WM} minimize "))),
            "settlement must not rewrite the holder: {:?}",
            fixture.fake.set_calls()
        );
    }

    // A pending entry whose intended value the host does not hold
    // is never adopted as applied.
    let fixture = fixture();
    {
        let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
            fixture.ledger_path.clone(),
        )
        .expect("seed open");
        ledger
            .prepare(
                format!("{WM}/minimize"),
                words(&["<Super>h", "mystery-entry", "<Super>H"]),
                words(&["mystery-entry", "<Super>H"]),
            )
            .expect("seed pending");
    }
    fixture.fake.plant(WM, "minimize", &["custom-drift"]);
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    assert!(plan.blockers.is_empty(), "blockers: {:?}", plan.blockers);
    fixture.backend.execute_apply(&plan).expect("execute");
    let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
    assert_eq!(entry.applied(), None);
    assert_eq!(
        entry.pending_intended().cloned(),
        Some(words(&["mystery-entry", "<Super>H"]))
    );
}

#[test]
fn reapply_settles_pending_at_after_without_write() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    auto_restore(&fixture);
    // Seed a crash-pending entry whose intended (the saved after)
    // value the host already holds.
    {
        let mut ledger = crate::preimage_ledger::ShortcutPreimageLedger::<Vec<String>>::open(
            fixture.ledger_path.clone(),
        )
        .expect("seed open");
        ledger
            .prepare(
                format!("{WM}/minimize"),
                words(&["<Super>h", "mystery-entry", "<Super>H"]),
                words(&["mystery-entry", "<Super>H"]),
            )
            .expect("seed pending");
    }
    fixture
        .fake
        .plant(WM, "minimize", &["mystery-entry", "<Super>H"]);
    fixture.fake.clear_calls();
    let outcome = reapply_with(
        &fixture.ledger_path,
        &fixture.backend.store,
        &fixture.backend.foreign_store,
        &[],
        &|| true,
    )
    .expect("reapply");
    assert!(
        outcome
            .already_applied
            .iter()
            .any(|k| k == &format!("{WM}/minimize")),
        "outcome: {outcome:?}"
    );
    let entry = ledger_entry(&fixture, &format!("{WM}/minimize")).expect("entry");
    assert_eq!(
        entry.applied().cloned(),
        Some(words(&["mystery-entry", "<Super>H"]))
    );
    assert_eq!(entry.pending_intended(), None);
    assert!(
        fixture
            .fake
            .set_calls()
            .iter()
            .all(|call| !call.starts_with(&format!("set {WM} minimize "))),
        "settlement must not rewrite the holder: {:?}",
        fixture.fake.set_calls()
    );
}

#[test]
fn unreadable_missing_schema_holder_keeps_restore_reachable() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    // The holder's schema disappears: it leaves the live
    // inventory and its reads fail, while its ledger entry and
    // saved approval remain.
    fixture
        .fake
        .avail
        .lock()
        .expect("avail")
        .retain(|schema| schema != WM);
    fixture.fake.fail_get(WM, "minimize");

    // The preview stays reachable: the readable holder is offered
    // for restore and the unreadable one is reported preserved
    // with its entry kept, instead of failing the whole preview.
    let restore_plan = fixture
        .backend
        .plan_restore()
        .expect("restore preview with one unreadable holder");
    assert!(restore_plan.entries.iter().any(|row| {
        row.0.starts_with("Revoke saved shortcut approval for ") && row.0.contains("minimize")
    }));
    assert!(
        restore_plan
            .entries
            .iter()
            .any(|e| e.0.contains("switch windows")),
        "preview entries: {:?}",
        restore_plan.entries
    );
    assert!(
        restore_plan
            .preserved_external_edits
            .iter()
            .any(|p| p.contains("minimize")),
        "preserved: {:?}",
        restore_plan.preserved_external_edits
    );

    // Executing revokes the approvals and restores the readable
    // holder; the unreadable holder is excluded from the sweep,
    // retained, and reported truthfully in the summary.
    let outcome = fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("restore with one unreadable holder");
    assert_eq!(outcome.applied_actions, 1);
    assert_eq!(outcome.host_writes, 2);
    assert_eq!(
        outcome.summary,
        "Restored 1 host binding(s); preserved 0 external edit(s); 1 unreadable holder(s) kept for later restore. Saved shortcut approvals were revoked."
    );
    assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));
    assert_eq!(
        fixture.fake.value(MUTTER, "switch-windows"),
        words(&["<Alt>Tab", "<Super>j"])
    );
    assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_some());

    // With the approvals revoked, releasing the chord is no
    // longer blocked by the missing holder.
    let mut released = default_intent();
    released.overrides.insert(ActionId::FocusLeft, Vec::new());
    let released_plan = fixture
        .backend
        .plan_apply(&released)
        .expect("released plan after partial restore");
    assert!(
        released_plan.blockers.is_empty(),
        "blockers: {:?}",
        released_plan.blockers
    );
    fixture
        .backend
        .execute_apply(&released_plan)
        .expect("released execute after partial restore");
}

#[test]
fn unreadable_holder_returning_after_digest_is_not_written() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    fixture
        .fake
        .avail
        .lock()
        .expect("avail")
        .retain(|schema| schema != WM);
    // Reads fail for the preview and for execute's digest recheck,
    // then the schema "returns": any later read would succeed.
    fixture.fake.fail_get_times(WM, "minimize", 2);

    let restore_plan = fixture
        .backend
        .plan_restore()
        .expect("restore preview with unreadable holder");
    assert!(
        restore_plan
            .preserved_external_edits
            .iter()
            .any(|p| p.contains("minimize")),
        "preserved: {:?}",
        restore_plan.preserved_external_edits
    );

    fixture.fake.clear_calls();
    let outcome = fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("execute restore");
    assert_eq!(
        outcome.summary,
        "Restored 1 host binding(s); preserved 0 external edit(s); 1 unreadable holder(s) kept for later restore. Saved shortcut approvals were revoked."
    );
    // The holder that became readable again after the digest was
    // excluded from the sweep: never written, entry retained.
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["mystery-entry", "<Super>H"])
    );
    assert!(
        fixture
            .fake
            .set_calls()
            .iter()
            .all(|call| !call.starts_with(&format!("set {WM} minimize "))),
        "unreadable-at-preview holder must not be written: {:?}",
        fixture.fake.set_calls()
    );
    assert!(ledger_entry(&fixture, &format!("{WM}/minimize")).is_some());
    assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));
    assert_eq!(
        fixture.fake.value(MUTTER, "switch-windows"),
        words(&["<Alt>Tab", "<Super>j"])
    );

    // Approval recovery is complete and a later retry, now that
    // the holder reads again, restores it normally.
    let retry_plan = fixture.backend.plan_restore().expect("retry preview");
    assert!(
        retry_plan.entries.iter().any(|e| e.0.contains("minimize")),
        "retry entries: {:?}",
        retry_plan.entries
    );
    fixture
        .backend
        .execute_restore(&retry_plan)
        .expect("retry restore");
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["<Super>h", "mystery-entry", "<Super>H"])
    );
}

#[test]
fn restore_preview_still_fails_closed_on_invalid_holder_value() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    fixture.fake.invalid_get(WM, "minimize");
    let error = fixture
        .backend
        .plan_restore()
        .expect_err("invalid holder value must fail closed, not become unreadable");
    assert!(error.to_string().contains("minimize"), "error: {error}");
}

#[test]
fn missing_schema_approval_without_saved_chord_errors_guiding_restore() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    // Leave the saved approval's holder/action intact but remove
    // every recognisable saved chord from it.
    let mut value: serde_json::Value =
        serde_json::from_str(&fixture.fake.payload_scalar()).expect("payload json");
    for approval in value["approvals"].as_array_mut().expect("approvals") {
        if approval["holder"] == serde_json::json!(format!("{WM}/minimize")) {
            approval["removed"] = serde_json::json!(["bogus-entry"]);
        }
    }
    fixture.fake.scalars.lock().expect("scalars").insert(
        (
            GNOME_SCHEMA_ID.to_owned(),
            SHORTCUT_BACKEND_STATE_KEY.to_owned(),
        ),
        value.to_string(),
    );
    fixture
        .fake
        .avail
        .lock()
        .expect("avail")
        .retain(|schema| schema != WM);

    let mut released = default_intent();
    released.overrides.insert(ActionId::FocusLeft, Vec::new());
    fixture.fake.clear_calls();
    let error = fixture
        .backend
        .plan_apply(&released)
        .expect_err("approval without a saved chord must error, not invent one");
    assert!(
        error.to_string().contains("Run Restore first"),
        "error must guide to Restore: {error}"
    );
    assert!(fixture.fake.set_calls().is_empty());

    // Restore remains the reachable recovery path.
    let restore_plan = fixture.backend.plan_restore().expect("restore plan");
    fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("restore");
    assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));
    let released_plan = fixture
        .backend
        .plan_apply(&released)
        .expect("released plan after restore");
    assert!(
        released_plan.blockers.is_empty(),
        "blockers after restore: {:?}",
        released_plan.blockers
    );
    fixture
        .backend
        .execute_apply(&released_plan)
        .expect("released execute after restore");
}

#[test]
fn drifted_approval_without_saved_chord_errors_guiding_restore() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");
    // Malformed saved approval over an externally drifted (still
    // available) holder: it must error guiding to Restore, never
    // vanish silently from the next persisted payload.
    let mut value: serde_json::Value =
        serde_json::from_str(&fixture.fake.payload_scalar()).expect("payload json");
    for approval in value["approvals"].as_array_mut().expect("approvals") {
        if approval["holder"] == serde_json::json!(format!("{WM}/minimize")) {
            approval["removed"] = serde_json::json!(["bogus-entry"]);
        }
    }
    fixture.fake.scalars.lock().expect("scalars").insert(
        (
            GNOME_SCHEMA_ID.to_owned(),
            SHORTCUT_BACKEND_STATE_KEY.to_owned(),
        ),
        value.to_string(),
    );
    fixture.fake.plant(WM, "minimize", &["custom-drift"]);
    fixture.fake.clear_calls();
    let error = fixture
        .backend
        .plan_apply(&default_intent())
        .expect_err("malformed approval over drift must error, not vanish");
    assert!(
        error.to_string().contains("Run Restore first"),
        "error must guide to Restore: {error}"
    );
    assert!(fixture.fake.set_calls().is_empty());
}

#[test]
fn unrelated_override_apply_carries_verbatim_approval_over_external_drift() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");

    let persisted_before = parse_payload_opt(&fixture.fake.payload_scalar())
        .expect("persisted")
        .expect("payload")
        .approvals
        .into_iter()
        .find(|approval| approval.holder == format!("{WM}/minimize"))
        .expect("saved wm approval");
    assert_eq!(persisted_before.action, ActionId::FocusLeft);
    assert_eq!(persisted_before.removed, words(&["<Super>h"]));

    // External drift replaces the stripped value. The drift does not
    // contain a freshly claimed chord for this holder, so the
    // existing drift-overwrite blocker stays out of the way.
    fixture.fake.plant(WM, "minimize", &["custom-drift"]);
    fixture.fake.clear_calls();

    // Unrelated OverrideOs intent: move <Super>h from FocusLeft to
    // ToggleFloat, keeping the chord claimed. A reconstructed
    // approval would name ToggleFloat as the causing action, so
    // exact equality below discriminates verbatim carry-over.
    let mut unrelated = default_intent();
    unrelated.overrides.insert(ActionId::FocusLeft, Vec::new());
    unrelated
        .overrides
        .insert(ActionId::ToggleFloat, vec![chord("Primary+H")]);
    let plan2 = fixture
        .backend
        .plan_apply(&unrelated)
        .expect("unrelated plan");
    assert!(
        !plan2
            .blockers
            .iter()
            .any(|blocker| blocker.holder_label.contains("minimize")),
        "drifted holder must not block unrelated apply: {:?}",
        plan2.blockers
    );
    assert!(
        plan2.host_mutations.iter().all(|mutation| match mutation {
            HostMutationKind::ClearForeign { holder_id, .. } => {
                !holder_id.ends_with("/minimize")
            }
            _ => true,
        }),
        "drifted holder must never be a mutation target: {:?}",
        plan2.host_mutations
    );
    let outcome = fixture
        .backend
        .execute_apply(&plan2)
        .expect("unrelated execute over drift");
    assert!(outcome.host_writes > 0, "unrelated apply must still write");
    assert_eq!(
        fixture.fake.value(WM, "minimize"),
        words(&["custom-drift"]),
        "no host write over external drift"
    );
    assert!(
        fixture
            .fake
            .set_calls()
            .iter()
            .all(|call| !call.starts_with(&format!("set {WM} minimize "))),
        "drifted holder must not be written: {:?}",
        fixture.fake.set_calls()
    );
    let persisted_after = parse_payload_opt(&fixture.fake.payload_scalar())
        .expect("persisted after")
        .expect("payload after")
        .approvals
        .into_iter()
        .find(|approval| approval.holder == format!("{WM}/minimize"))
        .expect("carried wm approval");
    assert_eq!(
        persisted_after, persisted_before,
        "runtime approval must be the exact saved approval, not a reconstruction"
    );

    // A later KeepOs Apply that would release the still-approved
    // chord stays blocked until an explicit Restore revokes it.
    let keep = ShortcutSettings {
        conflict_mode: ConflictMode::KeepOs,
        ..default_intent()
    };
    let blocked = fixture
        .backend
        .plan_apply(&keep)
        .expect("keep-os plan over drift");
    assert!(
        blocked
            .blockers
            .iter()
            .any(|blocker| blocker.holder_label.contains("minimize")
                && blocker.consequence.contains("Run Restore first")),
        "blocked KeepOs must be restore-first: {:?}",
        blocked.blockers
    );
    fixture.fake.clear_calls();
    assert!(fixture.backend.execute_apply(&blocked).is_err());
    assert!(fixture.fake.set_calls().is_empty());

    // After Restore, the approval clears and the same KeepOs Apply
    // proceeds without touching the externally drifted value.
    let restore_plan = fixture.backend.plan_restore().expect("restore plan");
    fixture
        .backend
        .execute_restore(&restore_plan)
        .expect("restore");
    assert!(fixture.fake.payload_scalar().contains("\"approvals\":[]"));
    let keep_plan = fixture
        .backend
        .plan_apply(&keep)
        .expect("keep-os plan after restore");
    assert!(
        !keep_plan
            .blockers
            .iter()
            .any(|blocker| blocker.holder_label.contains("minimize")),
        "KeepOs must proceed after restore: {:?}",
        keep_plan.blockers
    );
    fixture
        .backend
        .execute_apply(&keep_plan)
        .expect("keep-os execute after restore");
    assert_eq!(fixture.fake.value(WM, "minimize"), words(&["custom-drift"]));
}

#[test]
fn drift_blocker_guides_restore_before_apply() {
    let fixture = fixture();
    let plan = fixture.backend.plan_apply(&default_intent()).expect("plan");
    fixture.backend.execute_apply(&plan).expect("execute");

    // Return the holder to its actual original value, then add an
    // external entry so the live drift blocker fires on a claim the
    // default intent wants.
    let original = ledger_entry(&fixture, &format!("{WM}/minimize"))
        .expect("ledger entry")
        .original()
        .clone();
    assert_eq!(original, words(&["<Super>h", "mystery-entry", "<Super>H"]));
    let mut drifted = original.clone();
    drifted.push("external-edit".to_owned());
    fixture.fake.plant(
        WM,
        "minimize",
        &drifted.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    let drift_plan = fixture
        .backend
        .plan_apply(&default_intent())
        .expect("claimed drift plan");
    let drift_blocker = drift_plan
        .blockers
        .iter()
        .find(|blocker| blocker.holder_label.contains("minimize"))
        .expect("drift blocker");
    assert!(
        drift_blocker
            .consequence
            .contains("return the holder to its original value")
            && drift_blocker
                .consequence
                .contains("then run Restore before Apply"),
        "guidance must say return to original then Restore before Apply: {}",
        drift_blocker.consequence
    );
    assert_eq!(
        drift_blocker.remediation,
        HostConflictRemediation::RestoreAfterExternalRevert
    );
    assert!(drift_blocker.offers_restore());
}

#[test]
fn probe_reports_live_holders_and_is_complete() {
    let fixture = fixture();
    let resolved = fixture
        .backend
        .resolve_intent(
            &default_intent(),
            &fixture.backend.build_inventory().expect("inv"),
        )
        .expect("resolve");
    let report = fixture.backend.probe_conflicts(&resolved).expect("probe");
    assert!(report.probe_complete);
    assert!(
        report
            .conflicts
            .iter()
            .any(|c| c.action == ActionId::FocusLeft && c.holder_label.contains("minimize")),
        "conflicts: {:?}",
        report.conflicts
    );
}
