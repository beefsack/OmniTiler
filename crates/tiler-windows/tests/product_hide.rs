#![forbid(unsafe_code)]
use tiler_windows::model::{
    LEDGER_SCHEMA_VERSION, LedgerError, ProcessIdentity, ProductShowRestore, RecoveryLedger,
    WindowClaimKind, WindowIdentity, WindowShowState, generate_claim_tag, parse_ledger,
    product_show_restore, valid_claim_tag, validate_ledger, watcher_may_restore,
};
use tiler_windows::product_hide::{
    ProductTeardown, committed_has_same_claim, parse_watcher_ready, product_claim,
    project_topmost_hide_allowed, render_watcher_ready, shell_class_excluded, teardown_keep_ledger,
    watcher_ready_filename,
};

fn owner() -> ProcessIdentity {
    ProcessIdentity {
        pid: 100,
        process_creation: "0123456789abcdef".to_owned(),
        user_sid: "S-owner".to_owned(),
        session_id: 1,
        exe_path: "C:\\tools\\tiler-windows.exe".to_owned(),
    }
}

fn product_window() -> WindowIdentity {
    WindowIdentity {
        hwnd: 0xBEEF,
        process: ProcessIdentity {
            pid: 200,
            process_creation: "c-200".to_owned(),
            user_sid: "S-owner".to_owned(),
            session_id: 1,
            exe_path: "C:\\apps\\notepad.exe".to_owned(),
        },
        tag: "0123456789abcde1".to_owned(),
        kind: WindowClaimKind::Product,
        show: WindowShowState::default(),
        hide_uncertain: false,
    }
}

#[test]
fn nonce_format_and_generator() {
    assert!(valid_claim_tag("0123456789abcdef"));
    assert!(!valid_claim_tag(""));
    assert!(!valid_claim_tag("0000000000000000"));
    assert!(!valid_claim_tag("ABCDEF0123456789"));
    assert!(!valid_claim_tag("short"));
    for _ in 0..32 {
        let tag = generate_claim_tag(1234);
        assert!(valid_claim_tag(&tag), "generated {tag}");
    }
    let a = generate_claim_tag(42);
    let b = generate_claim_tag(42);
    assert_ne!(a, b, "per-hide nonces must differ");
}

#[test]
fn shell_exclusion_in_use() {
    assert!(shell_class_excluded("Shell_TrayWnd"));
    assert!(shell_class_excluded("Progman"));
    assert!(!shell_class_excluded("Notepad"));
}

#[test]
fn teardown_residue_rule() {
    use ProductTeardown::{AlreadyVisible, Retired, Revealed, Uncertain};
    assert!(!teardown_keep_ledger(&[]));
    assert!(!teardown_keep_ledger(&[Revealed, AlreadyVisible, Retired]));
    assert!(teardown_keep_ledger(&[Revealed, Uncertain]));
    assert!(teardown_keep_ledger(&[Uncertain]));
}

#[test]
fn watcher_binding_and_ready_format() {
    let captured = owner();
    assert!(watcher_may_restore(&captured, &captured));
    let mut replaced = captured.clone();
    replaced.process_creation = "ffffffffffffffff".to_owned();
    assert!(!watcher_may_restore(&captured, &replaced));
    let mut other_exe = captured.clone();
    other_exe.exe_path = "C:\\tools\\other.exe".to_owned();
    assert!(!watcher_may_restore(&captured, &other_exe));
    assert_eq!(watcher_ready_filename("abc"), "watcher-abc.ready");
    let rendered = render_watcher_ready("owner-hex", 4242, "watcher-hex");
    let parsed = parse_watcher_ready(&rendered).expect("roundtrip");
    assert_eq!(
        parsed,
        ("owner-hex".to_owned(), 4242, "watcher-hex".to_owned())
    );
    assert!(parse_watcher_ready("").is_none());
    assert!(parse_watcher_ready("only-owner\n").is_none());
    assert!(parse_watcher_ready("o\n0\nw\n").is_none());
    assert!(parse_watcher_ready("o\nnot-a-pid\nw\n").is_none());
    assert!(parse_watcher_ready("o\n12\n\n").is_none());
}

#[test]
fn product_claim_builder_sets_kind() {
    let claim = product_claim(0x1234, owner(), "0123456789abcde2".to_owned());
    assert_eq!(claim.kind, WindowClaimKind::Product);
    assert_eq!(claim.hwnd, 0x1234);
}

#[test]
fn orphan_cleanup_retains_only_same_hwnd_tag_claim() {
    let claim = product_window();
    // Same HWND+tag product claim retains: never cleanup.
    assert!(committed_has_same_claim(
        std::slice::from_ref(&claim),
        claim.hwnd,
        &claim.tag
    ));
    // Different tag does not retain.
    assert!(!committed_has_same_claim(
        std::slice::from_ref(&claim),
        claim.hwnd,
        "0123456789abcde9"
    ));
    // Different HWND does not retain.
    assert!(!committed_has_same_claim(
        std::slice::from_ref(&claim),
        0x1234,
        &claim.tag
    ));
    // Empty ledger never retains.
    assert!(!committed_has_same_claim(&[], claim.hwnd, &claim.tag));
}

#[test]
fn v4_roundtrip_and_older_refusal() {
    let ledger = RecoveryLedger {
        v: LEDGER_SCHEMA_VERSION,
        owner: owner(),
        windows: vec![product_window()],
        mouse_snap: None,
    };
    assert_eq!(LEDGER_SCHEMA_VERSION, 5);
    validate_ledger(&ledger).expect("v4 product ledger validates");
    let json = serde_json::to_string(&ledger).expect("json");
    assert_eq!(parse_ledger(&json).expect("parse"), ledger);
    // Empty v4 product tag cannot bind HWND reuse.
    let mut bad = ledger.clone();
    bad.windows[0].tag.clear();
    assert!(validate_ledger(&bad).is_err());
    // v2 carrying a product claim is version confusion.
    let mut confused = ledger.clone();
    confused.v = 2;
    assert!(validate_ledger(&confused).is_err());
    // Legacy helper-era rows (missing `kind`, or `kind: "helper"`) refuse at
    // parse: never reinterpreted as product claims.
    let legacy = serde_json::json!({
        "v": 2,
        "owner": owner(),
        "windows": [{"hwnd": 1, "process": {
            "pid": 200, "process_creation": "c-200", "user_sid": "S-owner",
            "session_id": 1, "exe_path": "C:\\apps\\a.exe"},
            "tag": "0123456789abcde3"}],
        "mouse_snap": null,
    });
    assert!(parse_ledger(&legacy.to_string()).is_err());
}

#[test]
fn helper_rows_refuse_but_v3_product_defaults_to_normal_restore() {
    // A product claim written before show-state capture has no `show`
    // field and restores as normal. Retired helper claims fail closed.
    // v1/v2 never carried product claims, so their fixtures stay helper-only.
    let helper_window = serde_json::json!({
        "hwnd": 1,
        "process": {
            "pid": 200, "process_creation": "c-200",
            "user_sid": "S-owner", "session_id": 1,
            "exe_path": "C:\\apps\\a.exe"},
        "tag": "tag-1",
        "kind": "helper",
    });
    let product_window_json = serde_json::json!({
        "hwnd": 1,
        "process": {
            "pid": 200, "process_creation": "c-200",
            "user_sid": "S-owner", "session_id": 1,
            "exe_path": "C:\\apps\\a.exe"},
        "tag": "0123456789abcde3",
        "kind": "product",
    });
    // Helper-era v1/v2 fixtures refuse at parse (no compatibility body).
    for v in [1, 2] {
        let fixture = serde_json::json!({
            "v": v,
            "owner": owner(),
            "windows": [helper_window.clone()],
            "mouse_snap": null,
        });
        assert!(parse_ledger(&fixture.to_string()).is_err());
    }
    let fixture = serde_json::json!({
        "v": 3,
        "owner": owner(),
        "windows": [product_window_json],
        "mouse_snap": null,
    });
    let parsed = parse_ledger(&fixture.to_string()).expect("prior version parses");
    assert_eq!(parsed.windows[0].show, WindowShowState::default());
    assert_eq!(
        product_show_restore(parsed.windows[0].show),
        ProductShowRestore::ShowNormal
    );
}

#[test]
fn v4_show_preimage_roundtrip() {
    let mut minimized = product_window();
    minimized.show = WindowShowState {
        minimized: true,
        maximized: false,
    };
    let mut maximized = product_window();
    maximized.hwnd = 0xBEEF + 1;
    maximized.tag = "0123456789abcde2".to_owned();
    maximized.show = WindowShowState {
        minimized: false,
        maximized: true,
    };
    let ledger = RecoveryLedger {
        v: LEDGER_SCHEMA_VERSION,
        owner: owner(),
        windows: vec![minimized, maximized],
        mouse_snap: None,
    };
    validate_ledger(&ledger).expect("v4 show preimages validate");
    let json = serde_json::to_string(&ledger).expect("json");
    let parsed = parse_ledger(&json).expect("v4 show preimages parse");
    assert_eq!(parsed, ledger);
    assert_eq!(
        product_show_restore(parsed.windows[0].show),
        ProductShowRestore::ShowMinimized
    );
    assert_eq!(
        product_show_restore(parsed.windows[1].show),
        ProductShowRestore::ShowMaximized
    );
}

#[test]
fn v3_reader_refuses_v4_show_ledger() {
    // The v3-era version gate (1/2/3 only) refuses a v4 ledger outright, so
    // an older reader can never silently ignore the show preimage, restore
    // retained windows unminimized, and delete the ledger.
    fn validate_as_v3_reader(ledger: &RecoveryLedger) -> bool {
        matches!(ledger.v, 1..=3)
    }
    let ledger = RecoveryLedger {
        v: LEDGER_SCHEMA_VERSION,
        owner: owner(),
        windows: vec![product_window()],
        mouse_snap: None,
    };
    assert_eq!(LEDGER_SCHEMA_VERSION, 5);
    assert!(!validate_as_v3_reader(&ledger));
    let v3 = RecoveryLedger { v: 3, ..ledger };
    assert!(validate_as_v3_reader(&v3));
}

#[test]
fn show_restore_intent_choices() {
    assert_eq!(
        product_show_restore(WindowShowState {
            minimized: false,
            maximized: false,
        }),
        ProductShowRestore::ShowNormal
    );
    assert_eq!(
        product_show_restore(WindowShowState {
            minimized: true,
            maximized: false,
        }),
        ProductShowRestore::ShowMinimized
    );
    assert_eq!(
        product_show_restore(WindowShowState {
            minimized: false,
            maximized: true,
        }),
        ProductShowRestore::ShowMaximized
    );
    // Corrupt-or-raced both-true preimage stays minimized, never unminimizes.
    assert_eq!(
        product_show_restore(WindowShowState {
            minimized: true,
            maximized: true,
        }),
        ProductShowRestore::ShowMinimized
    );
}

#[test]
fn v3_product_tag_format_enforced() {
    // Non-hex, uppercase, zero, short, and empty product tags never commit.
    for bad_tag in [
        "tag-1",
        "ABCDEF0123456789",
        "0000000000000000",
        "",
        "short",
        "0123456789abcdeg",
    ] {
        let mut window = product_window();
        window.tag = bad_tag.to_owned();
        let ledger = RecoveryLedger {
            v: LEDGER_SCHEMA_VERSION,
            owner: owner(),
            windows: vec![window],
            mouse_snap: None,
        };
        assert!(
            validate_ledger(&ledger).is_err(),
            "product tag must be rejected: {bad_tag:?}"
        );
    }
}

/// Raw v5-era ledger JSON for one product window, with the
/// `hide_uncertain` member present at the given literal value. Built as
/// JSON (never a struct literal) so the test compiles before the field
/// exists and fails on parser behaviour.
fn v5_ledger_json(hide_uncertain: bool) -> String {
    serde_json::json!({
        "v": 5,
        "owner": owner(),
        "windows": [{
            "hwnd": 0xBEEF_u64,
            "process": {
                "pid": 200, "process_creation": "c-200", "user_sid": "S-owner",
                "session_id": 1, "exe_path": "C:\\apps\\notepad.exe"},
            "tag": "0123456789abcde1",
            "kind": "product",
            "hide_uncertain": hide_uncertain,
        }],
        "mouse_snap": null,
    })
    .to_string()
}

/// The `hide_uncertain` value `parse_ledger` hands back for a one-window
/// ledger, read from the re-serialized JSON (never a struct field).
fn parsed_hide_uncertain(json: &str) -> serde_json::Value {
    let parsed = parse_ledger(json).expect("ledger parses");
    let roundtripped: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&parsed).expect("re-serialize"))
            .expect("roundtripped JSON");
    roundtripped["windows"][0]["hide_uncertain"].clone()
}

#[test]
fn v5_hide_uncertain_roundtrips_and_older_versions_default_false() {
    // v5 carries the durable uncertain-hide mark through the parser:
    // both literals survive a parse/re-serialize round trip.
    assert_eq!(
        parsed_hide_uncertain(&v5_ledger_json(true)),
        serde_json::json!(true),
        "v5 marked claim must parse and round-trip"
    );
    assert_eq!(
        parsed_hide_uncertain(&v5_ledger_json(false)),
        serde_json::json!(false),
        "v5 cleared claim must parse and round-trip"
    );
    // v4 and v3 ledgers written before the field existed parse with the
    // mark defaulting to false (unmarked claims keep their semantics):
    // a missing member must round-trip as an explicit false, never true.
    for v in [4, 3] {
        let fixture = serde_json::json!({
            "v": v,
            "owner": owner(),
            "windows": [{
                "hwnd": 0xBEEF_u64,
                "process": {
                    "pid": 200, "process_creation": "c-200", "user_sid": "S-owner",
                    "session_id": 1, "exe_path": "C:\\apps\\notepad.exe"},
                "tag": "0123456789abcde1",
                "kind": "product",
            }],
            "mouse_snap": null,
        });
        assert_eq!(
            parsed_hide_uncertain(&fixture.to_string()),
            serde_json::json!(false),
            "v{v} ledger without the field must default hide_uncertain false"
        );
    }
}

#[test]
fn v5_version_gates_hold_at_the_parser() {
    // A simulated v4-era reader (versions 1..=4 only, the pre-mark gate)
    // refuses the v5 ledger the current parser accepts, so an older
    // binary can never silently ignore the mark, retire a marked visible
    // claim, and delete the ledger.
    fn validate_as_v4_reader(ledger: &RecoveryLedger) -> bool {
        matches!(ledger.v, 1..=4)
    }
    let v5 = parse_ledger(&v5_ledger_json(true)).expect("current parser accepts v5");
    assert!(!validate_as_v4_reader(&v5));
    let v4_json = serde_json::json!({
        "v": 4,
        "owner": owner(),
        "windows": [],
        "mouse_snap": null,
    });
    let v4 = parse_ledger(&v4_json.to_string()).expect("current parser accepts v4");
    assert!(validate_as_v4_reader(&v4));
    // Unknown future versions refuse outright at the parser.
    let mut future: serde_json::Value =
        serde_json::from_str(&v5_ledger_json(true)).expect("v5 fixture JSON");
    future["v"] = serde_json::json!(6);
    assert_eq!(
        parse_ledger(&future.to_string()).expect_err("v6 must refuse"),
        LedgerError::UnsupportedVersion
    );
    // v5 binds the nonce exactly like v3/v4: an unbindable tag refuses.
    let mut bad_tag: serde_json::Value =
        serde_json::from_str(&v5_ledger_json(true)).expect("v5 fixture JSON");
    bad_tag["windows"][0]["tag"] = serde_json::json!("short");
    assert_eq!(
        parse_ledger(&bad_tag.to_string()).expect_err("v5 bad tag must refuse"),
        LedgerError::Malformed
    );
}

#[test]
fn project_topmost_gate_only_authenticates_raised_band() {
    // Normal tile with no band: no bypass needed or granted.
    assert!(!project_topmost_hide_allowed(None, false));
    assert!(!project_topmost_hide_allowed(Some(false), false));
    assert!(!project_topmost_hide_allowed(Some(true), false));
    // Project-raised band from a non-topmost prior: the only allowed case.
    assert!(project_topmost_hide_allowed(Some(false), true));
    // Preexisting topmost and unknown history refuse even when live.
    assert!(!project_topmost_hide_allowed(Some(true), true));
    assert!(!project_topmost_hide_allowed(None, true));
}
