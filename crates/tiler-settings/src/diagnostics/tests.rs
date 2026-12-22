use super::*;
use zip::ZipArchive;

fn exported_at() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_796_184_902).expect("valid timestamp")
}

fn metadata(platform: Platform) -> ExportMetadata {
    ExportMetadata {
        omnitiler_version: "0.1.0".to_owned(),
        git_commit: None,
        build_profile: BuildProfile::Debug,
        platform,
        os_version: "Fedora Linux 42".to_owned(),
        compositor: "KWin 6.6.4 (Wayland)".to_owned(),
        displays: vec![DisplayInfo {
            output_id: "out-0".to_owned(),
            logical_w: 2560,
            logical_h: 1440,
            scale_pct: 100,
            refresh_hz: 144,
            primary: true,
        }],
        daemon_reachable: true,
        active_log_level: None,
        redact_apps: true,
    }
}

fn base_request(log_dir: PathBuf) -> ExportRequest {
    ExportRequest {
        exported_at: exported_at(),
        metadata: metadata(Platform::LinuxKde),
        identity: ScrubIdentity {
            home: Some("/home/alice".to_owned()),
            hostname: Some("alice-laptop".to_owned()),
            username: Some("alice".to_owned()),
        },
        log_dir: Some(log_dir),
        health_snapshot: None,
        settings_effective: None,
        world_state_summary: None,
        compositor_journal: None,
        app_names: Vec::new(),
    }
}

fn world_with_app() -> Value {
    serde_json::json!({
        "schema_version": 1,
        "outputs": [],
        "windows": [{
            "opaque_id": "w-0",
            "app_class_or_hash": "firefox",
            "state": {"tiled": true, "floating": false}
        }]
    })
}

fn write_log(dir: &Path, name: &str, text: &str) {
    std::fs::write(dir.join(name), text).expect("write log");
}

fn read_entry(archive: &[u8], name: &str) -> String {
    let mut archive = ZipArchive::new(Cursor::new(archive)).expect("zip");
    let mut file = archive.by_name(name).expect("entry present");
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).expect("read entry");
    String::from_utf8(bytes).expect("utf8 entry")
}

fn entry_names(archive: &[u8]) -> Vec<String> {
    let mut archive = ZipArchive::new(Cursor::new(archive)).expect("zip");
    (0..archive.len())
        .map(|index| archive.by_index(index).expect("entry").name().to_owned())
        .collect()
}

#[test]
fn hostile_logs_are_scrubbed_and_fail_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = "\
2026-12-02T04:15:02.184Z | INFO  | broker | session-started | version=0.1.0 host=kde mode=host-owned
2026-12-02T04:15:03.184Z | WARN  | broker | command-refused | req=c-9 subject=w-3 reason=/home/alice/Documents/tax.pdf app=firefox
2026-12-02T04:15:04.184Z | WARN  | core | broker-fault | reason=https://example.com/private?q%3Dsecret host=alice@alice-laptop
2026-12-02T04:15:05.184Z | INFO  | broker | session-started | title=Super Secret Document
this is not a structured row and mentions /home/alice/secret.txt
2026-12-02T04:15:06.184Z | INFO  | broker | session-started | title=Another Secret
2026-12-02T04:15:09.184Z | INFO  | broker | session-started | \n";
    write_log(dir.path(), "broker.log", log);
    write_log(
        dir.path(),
        "broker.log.1",
        "2026-12-02T04:15:02.184Z | WARN  | broker | broker-fault | reason=/home/alice/rotated-secret.txt\ntitle=rotated secret\n",
    );
    write_log(
        dir.path(),
        "settings.log",
        "2026-12-02T04:15:07.184Z | INFO  | settings | settings-reloaded | app=firefox\n",
    );
    write_log(
        dir.path(),
        "panic.log",
        "2026-12-02T04:15:08.184Z | ERROR | panic | thread-panic | role=renderer file=render.rs line=1 col=2 payload=string\n",
    );

    let mut request = base_request(dir.path().to_path_buf());
    request.settings_effective = Some(serde_json::json!({
        "applications": [{"match": "firefox", "path": "/home/alice/game"}],
        "url": "https://example.com/settings"
    }));
    request.world_state_summary = Some(world_with_app());
    let built = build_archive(&request).expect("archive");
    let names = entry_names(&built.bytes);
    for expected in [
        README_ENTRY,
        MANIFEST_ENTRY,
        SETTINGS_ENTRY,
        WORLD_ENTRY,
        DAEMON_ENTRY,
        DAEMON_ROTATED_ENTRY,
        SETTINGS_LOG_ENTRY,
        PANIC_ENTRY,
    ] {
        assert!(
            names.iter().any(|name| name.as_str() == expected),
            "missing {expected}"
        );
    }
    assert!(!names.iter().any(|name| name.as_str() == HEALTH_ENTRY));

    let everything = names
        .iter()
        .map(|name| read_entry(&built.bytes, name))
        .collect::<String>();
    for forbidden in [
        "/home/alice",
        "alice-laptop",
        "alice@",
        "https://example.com",
        "Super Secret",
        "title=",
        "rotated secret",
    ] {
        assert!(!everything.contains(forbidden), "leaked {forbidden}");
    }
    for expected in ["<HOME-PATH>", "<URL>", "<USER>@<HOST>", "app-"] {
        assert!(everything.contains(expected), "missing {expected}");
    }

    let daemon = read_entry(&built.bytes, DAEMON_ENTRY);
    assert!(daemon.contains("app-"));
    assert!(daemon.contains("<URL>"));
    assert!(daemon.contains("<USER>@<HOST>"));
    assert!(daemon.contains("2026-12-02T04:15:09.184Z | INFO  | broker | session-started | \n"));
    assert!(!daemon.contains("firefox"));
    assert!(!daemon.contains("tax.pdf"));

    let settings = read_entry(&built.bytes, SETTINGS_ENTRY);
    assert!(settings.contains("<HOME-PATH>"));
    assert!(settings.contains("<URL>"));
    assert!(settings.contains("app-"));

    let manifest: Value =
        serde_json::from_str(&read_entry(&built.bytes, MANIFEST_ENTRY)).expect("manifest JSON");
    assert_eq!(manifest["schema_version"], 1);
    assert!(manifest.get("active_log_level").is_none());
    assert!(manifest.get("git_commit").is_none());
    assert!(
        manifest["files"]
            .as_array()
            .is_some_and(|files| !files.is_empty())
    );
    assert!(
        manifest["files"]
            .as_array()
            .is_some_and(|files| files.iter().all(|file| file["path"] != MANIFEST_ENTRY))
    );

    assert_eq!(built.files.len(), names.len());
    for file in &built.files {
        let bytes = read_entry(&built.bytes, &file.path);
        assert_eq!(file.bytes, bytes.len() as u64, "{} length", file.path);
        assert_eq!(
            file.sha256,
            sha256_hex(bytes.as_bytes()),
            "{} hash",
            file.path
        );
    }
}

#[test]
fn app_aliases_are_discovered_from_logs_and_world_without_caller_names() {
    let dir = tempfile::tempdir().expect("tempdir");
    write_log(
        dir.path(),
        "broker.log",
        "2026-12-02T04:15:02.184Z | INFO  | broker | session-started | app=firefox executable=Code.exe\n",
    );
    let mut request = base_request(dir.path().to_path_buf());
    request.settings_effective = Some(serde_json::json!({"app": "firefox"}));
    request.world_state_summary = Some(world_with_app());
    request.compositor_journal = Some(vec![JournalRecord {
        timestamp_unix_seconds: request.exported_at.unix_timestamp(),
        category: Some("omnitiler.shortcut".to_owned()),
        unit: None,
        comm: None,
        message: "omnitiler:shortcut app=firefox op=invoke".to_owned(),
    }]);
    request.app_names.clear();
    let built = build_archive(&request).expect("archive");
    let daemon = read_entry(&built.bytes, DAEMON_ENTRY);
    let settings = read_entry(&built.bytes, SETTINGS_ENTRY);
    let world = read_entry(&built.bytes, WORLD_ENTRY);
    let journal = read_entry(&built.bytes, JOURNAL_ENTRY);
    assert!(!daemon.contains("firefox"));
    assert!(!daemon.contains("Code.exe"));
    assert!(!settings.contains("firefox"));
    assert!(!world.contains("firefox"));
    assert!(!journal.contains("firefox"));
    let start = settings.find("app-").expect("alias") + "app-".len();
    let alias = &settings[start..start + 6];
    assert!(alias.chars().all(|character| character.is_ascii_hexdigit()));
    assert!(daemon.contains(&format!("app-{alias}")));
    assert!(world.contains(&format!("app-{alias}")));
    assert!(journal.contains(&format!("app-{alias}")));
}

#[test]
fn optional_sources_world_and_health_are_omitted_when_absent_or_offline() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    request.metadata.daemon_reachable = false;
    request.world_state_summary = Some(serde_json::json!({
        "schema_version": 1,
        "outputs": [],
        "windows": []
    }));
    let built = build_archive(&request).expect("archive");
    let names = entry_names(&built.bytes);
    assert!(!names.iter().any(|name| name.as_str() == WORLD_ENTRY));
    assert!(!names.iter().any(|name| name.as_str() == HEALTH_ENTRY));
    assert!(!names.iter().any(|name| name.as_str() == SETTINGS_ENTRY));
    let readme = read_entry(&built.bytes, README_ENTRY);
    assert!(readme.contains("health-snapshot.json: no live health source"));
    assert!(readme.contains("world-state-summary.json: daemon unavailable or no summary"));
}

#[test]
fn journal_lane_uses_allowlist_age_line_and_control_caps() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    let now = request.exported_at.unix_timestamp();
    request.compositor_journal = Some(vec![
        JournalRecord {
            timestamp_unix_seconds: now - 10,
            category: Some("omnitiler.activeborder".to_owned()),
            unit: None,
            comm: None,
            message: "omnitiler:paint reason=/home/alice/Secret.png title=hidden".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 12,
            category: Some("omnitiler.activeborder".to_owned()),
            unit: None,
            comm: None,
            message: "omnitiler:paint reason=Super%20Secret".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 15,
            category: Some("omnitiler.activeborder".to_owned()),
            unit: None,
            comm: None,
            message: "omnitiler:paint reason=/home/alice/Secret.png op=paint".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 20,
            category: Some("other.application".to_owned()),
            unit: None,
            comm: None,
            message: "foreign reason=/home/bob/secret".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 2_000,
            category: Some("omnitiler.shortcut".to_owned()),
            unit: None,
            comm: None,
            message: "omnitiler:shortcut op=old".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 30,
            category: Some("omnitiler.shortcut".to_owned()),
            unit: None,
            comm: None,
            message: "omnitiler:shortcut op=bad\ncontrol".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 40,
            category: Some("kwin_scripting".to_owned()),
            unit: None,
            comm: None,
            message: "omnitiler:world:ready ev=ready".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 45,
            category: Some("kwin_scripting".to_owned()),
            unit: None,
            comm: None,
            message: "omnitiler: installed unstructured prose".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 50,
            category: Some("omnitiler.shortcut title=secret-selector app=secret-app".into()),
            unit: None,
            comm: None,
            message: "omnitiler:shortcut op=inject".to_owned(),
        },
    ]);
    let built = build_archive(&request).expect("archive");
    let journal = read_entry(&built.bytes, JOURNAL_ENTRY);
    assert!(journal.contains("<HOME-PATH>"));
    assert!(!journal.contains("/home/alice"));
    assert!(!journal.contains("foreign"));
    assert!(!journal.contains("old"));
    assert!(!journal.contains("bad"));
    assert!(!journal.contains("hidden"));
    assert!(!journal.contains("Super"));
    assert!(!journal.contains("paint reason")); // prose is discarded
    assert!(!journal.contains("installed"));
    assert!(!journal.contains("secret-selector"));
    assert!(!journal.contains("secret-app"));
    assert!(!journal.contains("op=inject"));
    assert!(journal.contains("op=paint"));
    assert!(journal.contains("kwin_scripting | ev=ready"));
    let logs = read_entry(&built.bytes, README_ENTRY);
    assert!(logs.contains("allowlisted rows"));
}

#[test]
fn gnome_journal_rows_use_both_exact_units_and_scrub_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    request.metadata.platform = Platform::LinuxGnome;
    request.metadata.compositor = "GNOME Shell 48 (Wayland)".to_owned();
    let now = request.exported_at.unix_timestamp();
    let record = |timestamp: i64, unit: Option<&str>, message: &str| JournalRecord {
        timestamp_unix_seconds: timestamp,
        category: None,
        unit: unit.map(str::to_owned),
        comm: None,
        message: message.to_owned(),
    };
    // Production-format rows exactly as `gnome/src/log.ts` emits them:
    // leading `[omnitiler]` marker, optional level token, then closed
    // allowlisted fields led by `event=`.
    request.compositor_journal = Some(vec![
        record(
            now - 5,
            Some("org.gnome.Shell@wayland.service"),
            "[omnitiler] event=enabled scope=unscoped count=0",
        ),
        record(
            now - 6,
            Some("org.gnome.Shell@user.service"),
            "[omnitiler] warn: event=handshake-refused kind=transport",
        ),
        record(
            now - 7,
            Some("org.gnome.Shell@user.service"),
            "[omnitiler] debug: event=capture-pause state=paused",
        ),
        record(
            now - 8,
            Some("org.gnome.Shell@wayland.service"),
            "[omnitiler] event=bound gen=gen-1 reason=/home/alice/Secret.png",
        ),
        record(
            now - 9,
            Some("org.gnome.Shell@user.service"),
            "[omnitiler] event=resume-proof-retired reason=https://example.com/private",
        ),
        // Rogue rows: wrong unit, unmarked, missing unit, prose-only
        // producer shape, incidental (non-leading) marker, title tag.
        record(
            now - 10,
            Some("org.gnome.Shell@x11.service"),
            "[omnitiler] event=x11-only count=0",
        ),
        record(
            now - 11,
            Some("org.gnome.Shell@user.service"),
            "unrelated shell row event=unmarked",
        ),
        record(now - 12, None, "[omnitiler] event=enabled count=0"),
        record(
            now - 13,
            Some("org.gnome.Shell@user.service"),
            "[omnitiler] planner bound",
        ),
        record(
            now - 14,
            Some("org.gnome.Shell@user.service"),
            "shell notice [omnitiler] event=enabled count=0",
        ),
        record(
            now - 15,
            Some("org.gnome.Shell@user.service"),
            "[omnitiler] event=rogue title=Secret.png",
        ),
    ]);
    let built = build_archive(&request).expect("archive");
    let journal = read_entry(&built.bytes, JOURNAL_ENTRY);
    let lines: Vec<&str> = journal.lines().collect();
    assert_eq!(lines.len(), 5, "journal: {journal}");
    // The marker survives in the exported line, per exact unit.
    assert!(
        journal.contains(
            "[omnitiler] org.gnome.Shell@wayland.service | event=enabled scope=unscoped count=0"
        ),
        "{journal}"
    );
    assert!(
        journal.contains(
            "[omnitiler] org.gnome.Shell@user.service | event=handshake-refused kind=transport"
        ),
        "{journal}"
    );
    assert!(
        journal.contains("event=capture-pause state=paused"),
        "{journal}"
    );
    assert!(
        journal.contains("event=bound gen=gen-1 reason=<HOME-PATH>"),
        "{journal}"
    );
    assert!(
        journal.contains("event=resume-proof-retired reason=<URL>"),
        "{journal}"
    );
    for leaked in [
        "event=x11-only",
        "event=unmarked",
        "planner bound",
        "shell notice",
        "event=rogue",
        "/home/alice",
        "Secret.png",
        "example.com",
    ] {
        assert!(!journal.contains(leaked), "leaked {leaked}: {journal}");
    }
}

#[test]
fn kde_js_journal_rows_require_wayland_comm_prefix_and_safe_fields() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    let now = request.exported_at.unix_timestamp();
    request.compositor_journal = Some(vec![
        JournalRecord {
            timestamp_unix_seconds: now - 5,
            category: Some("js".to_owned()),
            unit: None,
            comm: Some("kwin_wayland".to_owned()),
            message: "omnitiler:world:ready ev=ready op=paint reason=/home/alice/Secret.png app=firefox unknown=hidden"
                .to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 6,
            category: Some("js".to_owned()),
            unit: None,
            comm: Some(".kwin_wayland-w".to_owned()),
            message: "omnitiler:world:ready ev=kept-wrapped".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 7,
            category: Some("js".to_owned()),
            unit: None,
            comm: Some("kwin_x11".to_owned()),
            message: "omnitiler:world:ready ev=omitted-x11".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 8,
            category: Some("js".to_owned()),
            unit: None,
            comm: None,
            message: "omnitiler:world:ready ev=omitted-missing".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 9,
            category: Some("js".to_owned()),
            unit: None,
            comm: Some("kwin_wayland".to_owned()),
            message: "foreign reason=/home/bob/secret ev=omitted-foreign".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 10,
            category: Some("js".to_owned()),
            unit: None,
            comm: Some("kwin_wayland".to_owned()),
            message: "loaded omnitiler-kwin ev=omitted-contains".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 11,
            category: Some("kwin_scripting".to_owned()),
            unit: None,
            comm: Some(".kwin_wayland-w".to_owned()),
            message: "omnitiler:world:ready ev=kept-scripting".to_owned(),
        },
        JournalRecord {
            timestamp_unix_seconds: now - 12,
            category: Some("omnitiler.activeborder".to_owned()),
            unit: None,
            comm: Some("kwin_x11".to_owned()),
            message: "omnitiler:paint op=kept-category".to_owned(),
        },
    ]);
    let built = build_archive(&request).expect("archive");
    let journal = read_entry(&built.bytes, JOURNAL_ENTRY);
    let lines: Vec<&str> = journal.lines().collect();
    assert_eq!(lines.len(), 4, "journal: {journal}");
    let js_line = lines
        .iter()
        .find(|line| line.contains(" | js | ev=ready"))
        .expect("js line");
    assert!(
        js_line.contains(" | js | ev=ready op=paint reason=<HOME-PATH> app=app-"),
        "js line: {js_line}"
    );
    for leaked in [
        "omitted-x11",
        "omitted-missing",
        "omitted-foreign",
        "omitted-contains",
        "/home/alice",
        "Secret.png",
        "firefox",
        "/home/bob",
        "omnitiler:",
        "world:ready",
        "hidden",
    ] {
        assert!(!journal.contains(leaked), "leaked {leaked}");
    }
    assert!(journal.contains(" | js | ev=kept-wrapped"));
    assert!(journal.contains(" | kwin_scripting | ev=kept-scripting"));
    assert!(journal.contains(" | omnitiler.activeborder | op=kept-category"));
}

#[test]
fn tail_caps_drop_old_content_and_unterminated_rows() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut text =
        "2026-12-02T04:15:02.184Z | INFO  | broker | session-started | reason=old-marker\n"
            .to_owned();
    text.push_str(
        &"2026-12-02T04:15:02.184Z | INFO  | broker | session-started | reason=filler\n"
            .repeat(80_000),
    );
    let new = "2026-12-02T04:15:02.184Z | INFO  | broker | session-started | reason=new-marker\n";
    text.push_str(new);
    text.push_str("2026-12-02T04:15:02.184Z | INFO  | broker | session-started | reason=partial");
    assert!(text.len() as u64 > DAEMON_LOG_TAIL_BYTES);
    write_log(dir.path(), "broker.log", &text);
    let built = build_archive(&base_request(dir.path().to_path_buf())).expect("archive");
    let daemon = read_entry(&built.bytes, DAEMON_ENTRY);
    assert!(daemon.contains("new-marker"));
    assert!(!daemon.contains("old-marker"));
    assert!(!daemon.contains("partial"));
    assert!(daemon.len() <= DAEMON_LOG_TAIL_BYTES as usize);
}

#[test]
fn atomic_write_is_no_clobber_and_uses_the_spec_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let request = base_request(dir.path().to_path_buf());
    assert_eq!(
        archive_file_name(exported_at()),
        "omnitiler-diagnostics-20261202-041502.zip"
    );
    let destination = dir.path().join(archive_file_name(exported_at()));
    let report = write_archive(&request, &destination).expect("first write");
    assert_eq!(report.path, destination);
    assert_eq!(report.bytes, std::fs::metadata(&destination).unwrap().len());
    assert_eq!(
        report.sha256,
        sha256_hex(&std::fs::read(&destination).unwrap())
    );
    let original = std::fs::read(&destination).unwrap();
    match write_archive(&request, &destination) {
        Err(ExportError::DestinationExists(path)) => assert_eq!(path, destination),
        other => panic!("expected DestinationExists, got {other:?}"),
    }
    assert_eq!(std::fs::read(&destination).unwrap(), original);
    let leftovers = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
        .count();
    assert_eq!(leftovers, 0);
}

#[test]
fn built_archive_write_matches_built_bytes_and_is_no_clobber() {
    let dir = tempfile::tempdir().expect("tempdir");
    let request = base_request(dir.path().to_path_buf());
    let built = build_archive(&request).expect("build archive");
    assert!(!built.preview_manifest.is_empty());
    let destination = dir.path().join(archive_file_name(exported_at()));
    let report = write_built_archive(&built, &destination).expect("write built archive");
    assert_eq!(report.bytes, built.bytes.len() as u64);
    assert_eq!(report.sha256, sha256_hex(&built.bytes));
    assert_eq!(std::fs::read(&destination).unwrap(), built.bytes);
    match write_built_archive(&built, &destination) {
        Err(ExportError::DestinationExists(path)) => assert_eq!(path, destination),
        other => panic!("expected DestinationExists, got {other:?}"),
    }
    assert_eq!(std::fs::read(&destination).unwrap(), built.bytes);
}

#[test]
fn json_entry_cap_and_archive_cap_fail_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    request.settings_effective = Some(serde_json::json!({
        "blob": "x".repeat(MAX_JSON_ENTRY_BYTES + 1)
    }));
    match build_archive(&request) {
        Err(ExportError::EntryTooLarge { name, .. }) => assert_eq!(name, SETTINGS_ENTRY),
        other => panic!("expected EntryTooLarge, got {other:?}"),
    }

    let mut incompressible = vec![0u8; MAX_ARCHIVE_BYTES as usize + 1024];
    let mut state = 0x1234_5678u32;
    for byte in &mut incompressible {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *byte = (state >> 24) as u8;
    }
    let entries = vec![ProcessedEntry::new(SETTINGS_ENTRY, incompressible)];
    match zip_entries(&entries) {
        Err(ExportError::ArchiveTooLarge { .. }) => {}
        other => panic!("expected cap rejection, got {other:?}"),
    }
}

#[test]
fn unknown_or_malformed_log_shapes_are_omitted() {
    assert!(validate_log_line(
        "2026-12-02T04:15:02.184Z | INFO  | broker | session-started | version=0.1.0"
    ));
    for line in [
        "2026-12-02T04:15:02.184Z | INFO  | broker | session-started | title=secret",
        "2026-12-02T04:15:02.184Z | INFO  | broker | unknown-event | version=0.1.0",
        "2026-12-02T04:15:02.184Z | INFO  | unknown | session-started | version=0.1.0",
        "2026-13-02T04:15:02.184Z | INFO  | broker | session-started | version=0.1.0",
        "2026-12-02T04:15:02.184Z | info  | broker | session-started | version=0.1.0",
        "2026-12-02T04:15:02.184Z | INFO  | broker | session-started | reason=%2f",
        "2026-12-02T04:15:02.184Z | INFO  | broker | session-started | reason=bad value",
        "2026-12-02T04:15:02.184Z | INFO  | broker | session-started | reason=ok | extra",
        "2026-12-02T04:15:02.184Z | INFO  | broker | session-started | reason=bad\u{7f}",
        "2026-12-02T04:15:02.184Z | INFO  | broker | session-started | reason=ok extra",
    ] {
        assert!(!validate_log_line(line), "accepted {line:?}");
    }
}

#[test]
fn non_linux_journal_lane_is_ignored() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    request.metadata.platform = Platform::Windows;
    request.compositor_journal = Some(vec![JournalRecord {
        timestamp_unix_seconds: request.exported_at.unix_timestamp(),
        category: Some("omnitiler.activeborder".to_owned()),
        unit: None,
        comm: None,
        message: "omnitiler: line".to_owned(),
    }]);
    let built = build_archive(&request).expect("archive");
    assert!(
        !entry_names(&built.bytes)
            .iter()
            .any(|name| name.as_str() == JOURNAL_ENTRY)
    );
}

#[test]
fn decoded_log_values_are_scrubbed_before_exact_reencoding() {
    let dir = tempfile::tempdir().expect("tempdir");
    for (home, encoded_home) in [
        ("/home/Alice Smith", "/home/Alice%20Smith"),
        ("/home/Élise", "/home/%C3%89lise"),
    ] {
        write_log(
            dir.path(),
            "broker.log",
            &format!(
                "2026-12-02T04:15:02.184Z | WARN  | broker | broker-fault | reason={encoded_home}/tax.pdf\n"
            ),
        );
        let mut request = base_request(dir.path().to_path_buf());
        request.identity.home = Some(home.to_owned());
        let built = build_archive(&request).expect("archive");
        let daemon = read_entry(&built.bytes, DAEMON_ENTRY);
        assert!(
            daemon.contains("<HOME-PATH>"),
            "missing redaction for {home}"
        );
        assert!(!daemon.contains("Alice"));
        assert!(!daemon.contains("Élise"));
        assert!(!daemon.contains("%C3%89"));
    }
}

#[test]
fn decoded_field_whitespace_is_scrubbed_as_one_value() {
    let dir = tempfile::tempdir().expect("tempdir");
    let log = "\
2026-12-02T04:15:02.184Z | WARN  | broker | broker-fault | reason=/home/alice/My%20Documents/tax.pdf
2026-12-02T04:15:03.184Z | WARN  | broker | broker-fault | reason=https://example.com/my%20secret
2026-12-02T04:15:04.184Z | WARN  | broker | broker-fault | reason=/home/bob/My%20Documents/other.pdf
2026-12-02T04:15:05.184Z | INFO  | broker | session-started | reason=/usr/lib/libfoo.so
2026-12-02T04:15:06.184Z | INFO  | broker | session-started | reason=/run/user/1000/My%20Documents/report.pdf
";
    write_log(dir.path(), "broker.log", log);
    let built = build_archive(&base_request(dir.path().to_path_buf())).expect("archive");
    assert_eq!(
        read_entry(&built.bytes, DAEMON_ENTRY),
        "\
2026-12-02T04:15:02.184Z | WARN  | broker | broker-fault | reason=<HOME-PATH>
2026-12-02T04:15:03.184Z | WARN  | broker | broker-fault | reason=<URL>
2026-12-02T04:15:04.184Z | WARN  | broker | broker-fault | reason=<HOME-PATH>
2026-12-02T04:15:05.184Z | INFO  | broker | session-started | reason=/usr/lib/libfoo.so
2026-12-02T04:15:06.184Z | INFO  | broker | session-started | reason=/run/user/<UID>/My%20Documents/report.pdf
"
    );
}

#[test]
fn app_aliases_only_rewrite_app_name_positions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    request.app_names = vec![
        "shared".to_owned(),
        "out-0".to_owned(),
        "host-owned".to_owned(),
    ];
    request.health_snapshot = Some(serde_json::json!({
        "application": "shared",
        "mode": "out-0",
        "displays": [{"output_id": "out-0"}]
    }));
    request.settings_effective = Some(serde_json::json!({
        "workspace_mode": "shared",
        "mode": "out-0",
        "application": "shared",
        "applications": [{"match": "shared", "mode": "out-0"}],
        "displays": [{"output_id": "out-0"}]
    }));
    request.world_state_summary = Some(serde_json::json!({
        "schema_version": 1,
        "outputs": [{
            "opaque_id": "out-0",
            "workspace_count": 1,
            "workspace_mode": "host-owned",
            "active_workspace_index": 0,
            "workspaces": [{
                "index": 0,
                "tiled": 0,
                "floating": 1,
                "fullscreen": 0,
                "sticky": 0,
                "held": 0
            }]
        }],
        "windows": [{
            "opaque_id": "w-0",
            "output": "out-0",
            "workspace_index": 0,
            "app_class_or_hash": "shared",
            "state": {"tiled": false, "floating": true},
            "rect": null,
            "hold_or_refusal_reason": null
        }]
    }));
    let built = build_archive(&request).expect("archive");
    let health: Value =
        serde_json::from_str(&read_entry(&built.bytes, HEALTH_ENTRY)).expect("health JSON");
    let settings: Value =
        serde_json::from_str(&read_entry(&built.bytes, SETTINGS_ENTRY)).expect("settings JSON");
    let world: Value =
        serde_json::from_str(&read_entry(&built.bytes, WORLD_ENTRY)).expect("world JSON");
    let alias = world["windows"][0]["app_class_or_hash"]
        .as_str()
        .expect("aliased app class");
    assert!(alias.starts_with("app-"));
    assert_eq!(health["application"], alias);
    assert_eq!(health["mode"], "out-0");
    assert_eq!(health["displays"][0]["output_id"], "out-0");
    assert_eq!(settings["workspace_mode"], "shared");
    assert_eq!(settings["mode"], "out-0");
    assert_eq!(settings["application"], alias);
    assert_eq!(settings["applications"][0]["match"], alias);
    assert_eq!(settings["applications"][0]["mode"], "out-0");
    assert_eq!(settings["displays"][0]["output_id"], "out-0");
    assert_eq!(world["outputs"][0]["opaque_id"], "out-0");
    assert_eq!(world["outputs"][0]["workspace_mode"], "host-owned");
    assert_eq!(world["windows"][0]["opaque_id"], "w-0");
    assert_eq!(world["windows"][0]["output"], "out-0");
}

#[test]
fn control_characters_in_display_output_id_are_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    for output_id in ["out-0\nInjected", "out-0\r", "out-0\u{7f}"] {
        let mut request = base_request(dir.path().to_path_buf());
        request.metadata.displays[0].output_id = output_id.to_owned();
        assert!(
            matches!(
                build_archive(&request),
                Err(ExportError::InvalidMetadata("displays.output_id"))
            ),
            "accepted {output_id:?}"
        );
    }
}

#[test]
fn no_log_directory_omits_every_log_entry_and_row() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    request.log_dir = None;
    let built = build_archive(&request).expect("archive");
    let names = entry_names(&built.bytes);
    for entry in [
        DAEMON_ENTRY,
        DAEMON_ROTATED_ENTRY,
        SETTINGS_LOG_ENTRY,
        PANIC_ENTRY,
    ] {
        assert!(!names.iter().any(|name| name.as_str() == entry));
    }
    let readme = read_entry(&built.bytes, README_ENTRY);
    assert!(!readme.contains("Log capture:"));
    assert!(!readme.contains("logs/daemon.log"));
}

#[test]
fn non_utc_export_times_use_utc_for_names_and_manifest_time() {
    let utc = OffsetDateTime::from_unix_timestamp(1_796_184_302).expect("timestamp");
    let local = utc.to_offset(UtcOffset::from_hms(-7, 0, 0).expect("offset"));
    assert_eq!(archive_file_name(local), archive_file_name(utc));
    assert_eq!(format_utc_timestamp(local), format_utc_timestamp(utc));
}

#[test]
fn invalid_world_summary_is_omitted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    let mut world = world_with_app();
    world["windows"][0]["state"]["tiled"] = Value::String("not a flag".into());
    request.world_state_summary = Some(world);
    let built = build_archive(&request).expect("archive");
    assert!(
        !entry_names(&built.bytes)
            .iter()
            .any(|name| name.as_str() == WORLD_ENTRY)
    );
}

#[test]
fn world_entry_drops_nested_title_fields() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    let mut world = world_with_app();
    world["windows"][0]["title"] = Value::String("private-title".into());
    world["windows"][0]["state"]["title"] = Value::String("private-state".into());
    request.world_state_summary = Some(world);
    let archive = build_archive(&request).expect("archive");
    let world = read_entry(&archive.bytes, WORLD_ENTRY);
    assert!(world.contains("\"w-0\""));
    assert!(!world.contains("private"));
}

#[test]
fn multiline_metadata_is_refused_before_archive_creation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut request = base_request(dir.path().to_path_buf());
    request.metadata.git_commit = Some("revision\nInjected readme line".to_owned());
    assert!(matches!(
        build_archive(&request),
        Err(ExportError::InvalidMetadata("git_commit"))
    ));
    request.metadata.git_commit = None;
    request.metadata.compositor.push('\r');
    assert!(matches!(
        build_archive(&request),
        Err(ExportError::InvalidMetadata("compositor"))
    ));
}
