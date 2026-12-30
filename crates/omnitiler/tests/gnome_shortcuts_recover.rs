//! Hermetic child-process checks for `omnitiler gnome-shortcuts-recover`.
//!
//! Every child runs with an explicit temporary `XDG_CONFIG_HOME`, the
//! keyfile GSettings backend, and `GSETTINGS_SCHEMA_DIR` pointing at
//! fixture schemas compiled for this test (`org.gnome.shell` with
//! `enabled-extensions` / `disabled-extensions` /
//! `disable-user-extensions`, plus `org.gnome.desktop.wm.keybindings`
//! with an `as` key), so no live setting is ever read or written. The
//! ledger is seeded through `tiler_settings::preimage_ledger` directly.
//!
//! `gsettings` and `glib-compile-schemas` are hard requirements: when
//! either is missing (or the compiled fixture schemas do not take
//! effect) the tests panic rather than claim coverage they did not get.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use tiler_settings::linux_gnome::GNOME_EXTENSION_UUID;
use tiler_settings::preimage_ledger::ShortcutPreimageLedger;

// On-disk ledger location under XDG_CONFIG_HOME. These mirror
// GNOME_SHORTCUT_PREIMAGE_DIR / GNOME_SHORTCUT_PREIMAGE_FILE in
// tiler-settings' (private) shortcut_ledger module, which only
// re-exports the recovery entry points at the linux_gnome root; if
// those values ever change, the behaviour assertions below fail.
const LEDGER_DIR: &str = "omnitiler";
const LEDGER_FILE: &str = "gnome-shortcut-preimage.json";
const SHELL_SCHEMA: &str = "org.gnome.shell";
const FOREIGN_SCHEMA: &str = "org.gnome.desktop.wm.keybindings";
const FOREIGN_KEY: &str = "switch-windows";
const LEDGER_KEY: &str = "org.gnome.desktop.wm.keybindings/switch-windows";
const ORIGINAL: [&str; 1] = ["<Alt>Tab"];
const STRIPPED: [&str; 1] = ["stripped"];

fn words(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn require_tool(program: &str) {
    // Launch only: gsettings exits 1 even for `--version` when the host
    // has no schemas installed. `Fixture::new` proves it really works.
    // The probe pins a `disabled:` bus address (never autolaunch) and
    // carries no display/runtime env, so GLib cannot activate a host
    // service (e.g. gvfs) on the real bus through it. Merely removing
    // `DBUS_SESSION_BUS_ADDRESS` would let libdbus autolaunch via
    // `$DISPLAY` on an unwrapped run.
    let ok = Command::new(program)
        .arg("--version")
        .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .is_ok();
    assert!(
        ok,
        "{program} is required for this test's compiled-fixture coverage; \
         refusing to claim coverage without it"
    );
}

struct TempRoot(PathBuf);

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_root(label: &str) -> TempRoot {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "omnitiler-gnome-shortcuts-recover-test-{}-{label}-{unique}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create temp root");
    TempRoot(root)
}

/// One isolated fixture: compiled schemas plus a private config home.
/// `include_enabled_key` builds the unknown-proof variant whose
/// `org.gnome.shell` schema has no `enabled-extensions` key, so that
/// read fails and the extension state is unprovable.
struct Fixture {
    _root: TempRoot,
    root_path: PathBuf,
    config_home: PathBuf,
    schema_dir: PathBuf,
    empty_path_dir: PathBuf,
}

impl Fixture {
    fn new(label: &str, include_enabled_key: bool) -> Self {
        require_tool("gsettings");
        require_tool("glib-compile-schemas");
        let root = temp_root(label);
        let root_path = root.0.clone();
        let schema_dir = root_path.join("schemas");
        let config_home = root_path.join("config");
        let empty_path_dir = root_path.join("empty-path");
        let runtime_dir = root_path.join("run");
        for dir in [&schema_dir, &config_home, &empty_path_dir, &runtime_dir] {
            std::fs::create_dir_all(dir).expect("create fixture dir");
        }

        let enabled_key = if include_enabled_key {
            r#"    <key name="enabled-extensions" type="as"><default>[]</default></key>
"#
        } else {
            ""
        };
        let shell_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<schemalist>
  <schema id="org.gnome.shell" path="/org/gnome/shell/">
{enabled_key}    <key name="disabled-extensions" type="as"><default>[]</default></key>
    <key name="disable-user-extensions" type="b"><default>false</default></key>
  </schema>
</schemalist>
"#
        );
        let foreign_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<schemalist>
  <schema id="org.gnome.desktop.wm.keybindings" path="/org/gnome/desktop/wm/keybindings/">
    <key name="switch-windows" type="as"><default>['&lt;Alt&gt;Tab']</default></key>
  </schema>
</schemalist>
"#;
        std::fs::write(schema_dir.join("org.gnome.shell.gschema.xml"), shell_xml)
            .expect("write org.gnome.shell fixture schema");
        std::fs::write(
            schema_dir.join("org.gnome.desktop.wm.keybindings.gschema.xml"),
            foreign_xml,
        )
        .expect("write foreign fixture schema");
        let compiled = Command::new("glib-compile-schemas")
            .arg(&schema_dir)
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .output()
            .expect("run glib-compile-schemas on fixture schemas");
        assert!(
            compiled.status.success(),
            "glib-compile-schemas failed on fixture schemas: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );

        let fixture = Self {
            _root: root,
            root_path,
            config_home,
            schema_dir,
            empty_path_dir,
        };
        // Prove the fixture schemas (not any host system schema) are
        // the ones being read; otherwise this environment cannot
        // claim isolated coverage and must fail loudly.
        let switch_default = fixture.gsettings_get(FOREIGN_SCHEMA, FOREIGN_KEY);
        assert_eq!(
            switch_default, "['<Alt>Tab']",
            "fixture schemas are not in effect for {FOREIGN_SCHEMA} (got {switch_default:?}); \
             refusing to claim isolated coverage"
        );
        if include_enabled_key {
            let enabled_default = fixture.gsettings_get(SHELL_SCHEMA, "enabled-extensions");
            assert!(
                enabled_default.contains("[]"),
                "fixture schemas are not in effect for {SHELL_SCHEMA} \
                 enabled-extensions (got {enabled_default:?})"
            );
        }
        fixture
    }

    fn ledger_path(&self) -> PathBuf {
        self.config_home.join(LEDGER_DIR).join(LEDGER_FILE)
    }

    /// Environment shared by every gsettings/binary child: private
    /// config home, keyfile backend, fixture schemas, and no inherited
    /// XDG locations that could reach live settings.
    fn child_env(&self, path_value: &OsString) -> Vec<(String, OsString)> {
        vec![
            ("PATH".to_owned(), path_value.clone()),
            (
                "HOME".to_owned(),
                self.root_path.join("home").into_os_string(),
            ),
            (
                "XDG_CONFIG_HOME".to_owned(),
                self.config_home.as_os_str().to_owned(),
            ),
            (
                "XDG_DATA_HOME".to_owned(),
                self.root_path.join("data").into_os_string(),
            ),
            (
                "XDG_STATE_HOME".to_owned(),
                self.root_path.join("state").into_os_string(),
            ),
            (
                "XDG_CACHE_HOME".to_owned(),
                self.root_path.join("cache").into_os_string(),
            ),
            (
                "XDG_RUNTIME_DIR".to_owned(),
                self.root_path.join("run").into_os_string(),
            ),
            // Structural bus isolation: `disabled:` refuses every
            // connection and never autolaunches, unlike a merely
            // removed address (which falls back to `$DISPLAY`).
            (
                "DBUS_SESSION_BUS_ADDRESS".to_owned(),
                OsString::from("disabled:"),
            ),
            ("GSETTINGS_BACKEND".to_owned(), OsString::from("keyfile")),
            (
                "GSETTINGS_SCHEMA_DIR".to_owned(),
                self.schema_dir.as_os_str().to_owned(),
            ),
        ]
    }

    /// Apply `child_env` plus the display removals `child_env` cannot
    /// express: no `DISPLAY`/`WAYLAND_DISPLAY` inheritance, so no
    /// autolaunch or display contact is reachable from any child.
    fn apply_child_env(&self, command: &mut Command, path_value: &OsString) {
        command.env_remove("DISPLAY");
        command.env_remove("WAYLAND_DISPLAY");
        for (name, value) in self.child_env(path_value) {
            command.env(name, value);
        }
    }

    fn inherited_path(&self) -> OsString {
        std::env::var_os("PATH").expect("test environment PATH is required to run gsettings")
    }

    fn gsettings(&self, args: &[&str]) -> Output {
        let mut command = Command::new("gsettings");
        command.args(args);
        self.apply_child_env(&mut command, &self.inherited_path());
        command.output().expect("run fixture gsettings")
    }

    fn gsettings_set(&self, schema: &str, key: &str, value: &str) {
        let output = self.gsettings(&["set", schema, key, value]);
        assert!(
            output.status.success(),
            "gsettings set {schema} {key} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn gsettings_get(&self, schema: &str, key: &str) -> String {
        let output = self.gsettings(&["get", schema, key]);
        assert!(
            output.status.success(),
            "gsettings get {schema} {key} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn run_recover(&self, path_value: &OsString) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_omnitiler"));
        command.arg("gnome-shortcuts-recover");
        self.apply_child_env(&mut command, path_value);
        command
            .output()
            .expect("run omnitiler gnome-shortcuts-recover")
    }
}

/// Seed one applied entry through the production ledger API:
/// host original `before`, host holds the stripped `intended` after
/// the (simulated) apply.
fn seed_applied(fixture: &Fixture, original: &[&str], applied: &[&str]) {
    let path = fixture.ledger_path();
    std::fs::create_dir_all(path.parent().expect("ledger parent")).expect("create ledger dir");
    let mut ledger =
        ShortcutPreimageLedger::<Vec<String>>::open(path).expect("open ledger for seeding");
    ledger
        .prepare(LEDGER_KEY.to_owned(), words(original), words(applied))
        .expect("seed ledger prepare");
    ledger
        .record_applied(LEDGER_KEY, words(applied))
        .expect("seed ledger record_applied");
}

fn ledger_entries(fixture: &Fixture) -> usize {
    ShortcutPreimageLedger::<Vec<String>>::open(fixture.ledger_path())
        .expect("reopen ledger")
        .entries()
        .len()
}

fn gvariant_list(items: &[&str]) -> String {
    let joined: Vec<String> = items.iter().map(|item| format!("'{item}'")).collect();
    format!("[{}]", joined.join(", "))
}

#[test]
fn absent_ledger_exits_clean_without_host_invocation() {
    let fixture = Fixture::new("absent", true);
    assert!(!fixture.ledger_path().exists());
    // PATH holds no tools at all: any gsettings spawn would fail.
    let output = fixture.run_recover(&fixture.empty_path_dir.clone().into_os_string());
    assert!(
        output.status.success(),
        "absent ledger must exit 0, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !fixture.ledger_path().exists(),
        "absent ledger must stay absent"
    );
    assert_eq!(ledger_entries(&fixture), 0);
}

#[test]
fn empty_ledger_exits_clean_without_host_invocation() {
    let fixture = Fixture::new("empty", true);
    let path = fixture.ledger_path();
    std::fs::create_dir_all(path.parent().expect("ledger parent")).expect("create ledger dir");
    // Existing-but-empty ledger document (same envelope the unit
    // tests seed); the API has no publish-empty operation.
    std::fs::write(&path, br#"{"version":1,"entries":{}}"#).expect("write empty ledger");
    let before = std::fs::read(&path).expect("read empty ledger back");
    let output = fixture.run_recover(&fixture.empty_path_dir.clone().into_os_string());
    assert!(
        output.status.success(),
        "empty ledger must exit 0, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        std::fs::read(&path).expect("reread empty ledger"),
        before,
        "empty ledger must be left byte-identical"
    );
}

#[test]
fn nonempty_ledger_with_extension_enabled_restores_nothing() {
    let fixture = Fixture::new("enabled", true);
    seed_applied(&fixture, &ORIGINAL, &STRIPPED);
    fixture.gsettings_set(FOREIGN_SCHEMA, FOREIGN_KEY, &gvariant_list(&STRIPPED));
    fixture.gsettings_set(
        SHELL_SCHEMA,
        "enabled-extensions",
        &gvariant_list(&[GNOME_EXTENSION_UUID]),
    );

    let output = fixture.run_recover(&fixture.inherited_path());
    assert!(
        output.status.success(),
        "enabled extension must exit 0, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fixture.gsettings_get(FOREIGN_SCHEMA, FOREIGN_KEY),
        gvariant_list(&STRIPPED),
        "enabled extension: foreign value must be left stripped"
    );
    assert_eq!(
        ledger_entries(&fixture),
        1,
        "enabled extension: ledger entry must be retained for re-apply"
    );
}

#[test]
fn nonempty_ledger_with_extension_disabled_restores_orphan() {
    let fixture = Fixture::new("disabled", true);
    seed_applied(&fixture, &ORIGINAL, &STRIPPED);
    fixture.gsettings_set(FOREIGN_SCHEMA, FOREIGN_KEY, &gvariant_list(&STRIPPED));
    fixture.gsettings_set(
        SHELL_SCHEMA,
        "disabled-extensions",
        &gvariant_list(&[GNOME_EXTENSION_UUID]),
    );

    let output = fixture.run_recover(&fixture.inherited_path());
    assert!(
        output.status.success(),
        "disabled extension must exit 0, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fixture.gsettings_get(FOREIGN_SCHEMA, FOREIGN_KEY),
        gvariant_list(&ORIGINAL),
        "disabled extension: orphaned foreign value must be restored to its preimage"
    );
    assert_eq!(
        ledger_entries(&fixture),
        0,
        "disabled extension: restored ledger entry must be settled"
    );
}

#[test]
fn unknown_extension_state_fails_nonzero_without_mutation() {
    // No enabled-extensions key in the fixture schema: that read
    // fails, neither list positively proves the state, so login
    // recovery must fail closed.
    let fixture = Fixture::new("unknown", false);
    seed_applied(&fixture, &ORIGINAL, &STRIPPED);
    fixture.gsettings_set(FOREIGN_SCHEMA, FOREIGN_KEY, &gvariant_list(&STRIPPED));
    let ledger_before = std::fs::read(fixture.ledger_path()).expect("read seeded ledger");

    let output = fixture.run_recover(&fixture.inherited_path());
    assert!(
        !output.status.success(),
        "unknown extension state must exit nonzero"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "error: GNOME shortcut recovery could not verify the extension is disabled\n"
    );
    assert_eq!(
        fixture.gsettings_get(FOREIGN_SCHEMA, FOREIGN_KEY),
        gvariant_list(&STRIPPED),
        "unknown state: foreign value must not be mutated"
    );
    assert_eq!(
        std::fs::read(fixture.ledger_path()).expect("reread seeded ledger"),
        ledger_before,
        "unknown state: ledger must be left byte-identical"
    );
    assert_eq!(ledger_entries(&fixture), 1, "entry must be retained");
}

#[test]
fn recover_rejects_arguments() {
    let fixture = Fixture::new("args", true);
    let mut command = Command::new(env!("CARGO_BIN_EXE_omnitiler"));
    command.args(["gnome-shortcuts-recover", "extra"]);
    fixture.apply_child_env(&mut command, &fixture.inherited_path());
    let output = command.output().expect("run omnitiler with extra argument");
    assert!(
        !output.status.success(),
        "extra arguments must exit nonzero"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "error: gnome-shortcuts-recover takes no arguments\n"
    );
}
