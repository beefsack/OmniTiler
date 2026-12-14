//! Mechanical split of `fixture_leg.rs` cfg tests (no behavior change).

use super::*;

fn test_opts(chords: Vec<&str>) -> FixtureLegOpts {
    FixtureLegOpts {
        seconds: 90,
        chords: chords.into_iter().map(str::to_owned).collect(),
        preset: InputPreset::Compatible,
        modifier: ProbeModifier::Ctrl,
        signer: "designated => test".to_owned(),
        focus_follows_cursor: false,
        hover_probe: false,
        corrupt_intent_store: false,
    }
}

#[test]
fn leg_bounds_reject_before_effects() {
    // Usage shapes refuse purely: no baseline, no run dir, no launch.
    // The leg max reuses the product bound exactly (no hardcoded
    // mismatch): the seconds ride verbatim into the product flag.
    assert_eq!(LEG_MAX_SECONDS, crate::tile::MAX_TILE_SECONDS);
    assert_eq!(LEG_MIN_SECONDS, 60);
    let mut bad_seconds = test_opts(vec!["focus-h"]);
    bad_seconds.seconds = 10;
    assert!(run_fixture_leg(bad_seconds).unwrap_err().0 == 2);
    let mut over_seconds = test_opts(vec!["focus-h"]);
    over_seconds.seconds = LEG_MAX_SECONDS + 1;
    let err = run_fixture_leg(over_seconds).unwrap_err();
    assert_eq!(err.0, 2);
    let no_chords = test_opts(vec![]);
    assert!(run_fixture_leg(no_chords).unwrap_err().0 == 2);
    let bad_chord = test_opts(vec!["teleport"]);
    let err = run_fixture_leg(bad_chord).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("teleport"));
    // The hover probe needs one tall anchor plus a stacked pair: fewer
    // chords refuse with usage (exit 2) before any run dir or effect.
    let mut short_hover = test_opts(vec!["focus-h", "focus-j"]);
    short_hover.hover_probe = true;
    let err = run_fixture_leg(short_hover).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("--hover-probe"), "{}", err.1);
}

#[test]
fn composite_readback_chord_refuses_mixed_and_product_shapes() {
    // Usage refusals before any baseline, Space, or launch effect: the
    // qualification arm runs alone, Compatible, and without the product
    // diagnostic probes.
    let mixed = test_opts(vec![COMPOSITE_READBACK_CHORD, "focus-h"]);
    let err = run_fixture_leg(mixed).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("must be the only --chord"), "{}", err.1);
    let mut authentic = test_opts(vec![COMPOSITE_READBACK_CHORD]);
    authentic.preset = InputPreset::Authentic;
    let err = run_fixture_leg(authentic).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("needs --preset compatible"), "{}", err.1);
    let mut hover = test_opts(vec![COMPOSITE_READBACK_CHORD]);
    hover.hover_probe = true;
    let err = run_fixture_leg(hover).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("refuses --hover-probe"), "{}", err.1);
}

#[test]
fn composite_secondary_chords_pin_explicit_target_without_fallback() {
    use CompositeKind::{Normal, Reopen};
    let leg = |chord: &str| CompositeLeg::from_chord(chord).unwrap();
    // Default (no segment) stays the main target on every existing kind.
    assert_eq!(
        leg(COMPOSITE_READBACK_CHORD),
        CompositeLeg {
            kind: Normal,
            secondary: false,
        }
    );
    assert_eq!(leg("composite-readback-reopen").kind, Reopen);
    assert!(!leg("composite-readback-reopen").secondary);
    assert_eq!(
        leg("composite-readback-unrelated-close").kind,
        CompositeKind::UnrelatedClose
    );
    assert_eq!(
        leg("composite-readback-unexpected-row").kind,
        CompositeKind::UnexpectedRow
    );
    // Only the exact secondary normal and reopen chords pin the explicit
    // non-main target.
    assert_eq!(leg("composite-readback-secondary").kind, Normal);
    assert!(leg("composite-readback-secondary").secondary);
    assert_eq!(leg("composite-readback-reopen-secondary").kind, Reopen);
    assert!(leg("composite-readback-reopen-secondary").secondary);
    // Every other secondary spelling (the infix alias, secondary
    // negatives, doubled or bogus segments) is unknown, never parsed
    // as a main-target chord.
    for chord in [
        "composite-readback-secondary-reopen",
        "composite-readback-unrelated-close-secondary",
        "composite-readback-unexpected-row-secondary",
        "composite-readback-secondary-secondary",
        "composite-readback-secondary-bogus",
        "composite-readback-bogus-secondary",
        "composite-readback-secondar",
        "secondary",
    ] {
        assert!(CompositeLeg::from_chord(chord).is_none(), "{chord}");
    }
    // The secondary arm inherits the same alone/Compatible usage gate.
    let mut authentic = test_opts(vec!["composite-readback-secondary"]);
    authentic.preset = InputPreset::Authentic;
    let err = run_fixture_leg(authentic).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("needs --preset compatible"), "{}", err.1);
}

#[test]
fn stripped_fixture_requirement_refuses_at_preflight() {
    let mut opts = test_opts(vec![DETACHED_FULLSCREEN_CHORD]);
    opts.signer =
        r#"identifier "io.github.omnitiler.live-fixture" and anchor apple generic"#.to_owned();
    let err = run_fixture_leg(opts).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(
        err.1.contains("complete fixture designated requirement"),
        "{err:?}"
    );
}

#[test]
fn chord_post_waits_for_focus_eligibility() {
    // The product consumes owned chords before dispatch and refuses a
    // basic hit until its eligibility attest catches the fresh focus, so
    // the runner must pace between the fixture-side focus and the post.
    // The leg source is production-only now that its tests live in
    // `fixture_leg_tests.rs`.
    let source = include_str!("fixture_leg.rs");
    let focus_at = source.find("driver.focus(caller, *wid)?;").expect("focus");
    let pace_at = source
        .find("settle_hold(FOCUS_SETTLE_MS)?;")
        .expect("focus pacing");
    let post_at = source
        .find("driver.post(caller, *wid, chord")
        .expect("post");
    assert!(focus_at < pace_at && pace_at < post_at);
    // 500ms constant is documented above the runner's constant; the
    // ordering is the code fact this test pins.
}

#[test]
fn settle_window_is_bounded_and_lifetime_fitted() {
    // Unset/empty/zero: no hold at all (unchanged leg timing).
    assert_eq!(settle_ms_from(None, 90).expect("unset"), 0);
    assert_eq!(settle_ms_from(Some(""), 90).expect("empty"), 0);
    assert_eq!(settle_ms_from(Some("  "), 90).expect("blank"), 0);
    assert_eq!(settle_ms_from(Some("0"), 90).expect("zero"), 0);
    // Valid windows parse exactly (trimmed).
    assert_eq!(settle_ms_from(Some(" 15000 "), 90).expect("valid"), 15_000);
    assert_eq!(settle_ms_from(Some("20000"), 90).expect("max"), 20_000);
    // Non-numeric and over-bound values refuse before any effect.
    assert!(settle_ms_from(Some("1s"), 90).is_err());
    assert!(settle_ms_from(Some("-5"), 90).is_err());
    assert!(settle_ms_from(Some("20001"), 120).is_err());
    // Both holds plus the shutdown margin must fit the product lifetime.
    assert!(settle_ms_from(Some("20000"), 49).is_err());
    assert_eq!(settle_ms_from(Some("20000"), 50).expect("fits"), 20_000);
    assert!(settle_ms_from(Some("15000"), 39).is_err());
    assert_eq!(settle_ms_from(Some("15000"), 40).expect("fits"), 15_000);
}

#[test]
fn rapid_product_configs_validate_and_arm_numbered_selects() {
    use crate::fixture_rapid::RapidKind;
    for chord in [
        "rapid-right-once",
        "rapid-numbered",
        "rapid-right-x3",
        "rapid-previous",
        "rapid-burst13-first5",
        "rapid-burst13-first4",
    ] {
        let arm = RapidKind::from_chord(chord).unwrap();
        let modifier = arm.modifier();
        validate_rapid_product_config(InputPreset::Compatible, modifier)
            .unwrap_or_else(|err| panic!("{chord}: {err}"));
        if !matches!(arm, RapidKind::RightOnce | RapidKind::RightX3) {
            let bindings = crate::input_policy::effective_bindings(
                InputPreset::Compatible,
                modifier,
                &crate::tile::product_catalogue(),
            );
            assert_eq!(
                crate::workspace_select::numbered_select_ordinals(&bindings),
                (1..=9).collect::<Vec<_>>(),
                "{chord}"
            );
        }
    }
    let mut old = test_opts(vec!["rapid-numbered"]);
    old.modifier = ProbeModifier::Shift;
    let (code, message) = run_fixture_leg(old).unwrap_err();
    assert_eq!(code, 2);
    assert!(message.contains("needs --ctrl=meta"), "{message}");
}

#[test]
fn pre_start_product_refusal_requires_exact_run_and_terminal_body() {
    let dir = bundle_test_parent("start-refused");
    write_test_file(&dir.join("run-id"), "owned-run\n");
    write_test_file(&dir.join("stdout.log"), "");
    let outcome = dir.join("outcome.json");
    assert!(read_product_startup_refusal(&dir, "owned-run").is_none());
    write_test_file(&outcome, "{");
    assert!(read_product_startup_refusal(&dir, "owned-run").is_none());
    write_test_file(
        &outcome,
        r#"{"outcome":"refused","reason":"invalid config","runid":"foreign"}"#,
    );
    assert!(read_product_startup_refusal(&dir, "owned-run").is_none());
    write_test_file(
        &outcome,
        r#"{"outcome":"refused","reason":"invalid config"}"#,
    );
    assert!(read_product_startup_refusal(&dir, "foreign").is_none());
    assert_eq!(
        read_product_startup_refusal(&dir, "owned-run").unwrap()["reason"],
        "invalid config"
    );
    write_test_file(
        &dir.join("stdout.log"),
        r#"{"tilestarted":true,"pid":42,"runid":"owned-run"}"#,
    );
    assert!(read_product_startup_refusal(&dir, "owned-run").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn product_argv_carries_fixed_scope_and_private_gate_ids() {
    // Production launch args: the fixed fixture scope, the leg seconds
    // verbatim (always product-accepted), the exact-run directory, and
    // the private gate IDs. Never unscoped, never another scope.
    let opts = test_opts(vec!["select-3", "send-3"]);
    let product_dir = std::path::Path::new("/tmp/leg-run/product");
    let argv = product_argv(
        opts.seconds,
        opts.preset,
        opts.modifier,
        opts.focus_follows_cursor,
        product_dir,
        &[1001, 1002],
        Some(11),
    );
    assert_eq!(argv[1], "tile");
    assert!(argv.contains(&"--user-start".to_owned()));
    let scopes: Vec<&String> = argv
        .windows(2)
        .filter(|pair| pair[0] == "--scope")
        .map(|pair| &pair[1])
        .collect();
    assert_eq!(scopes, vec![FIXTURE_SCOPE]);
    assert!(!argv.iter().any(|arg| arg == "--unscoped"));
    let seconds = argv
        .windows(2)
        .find(|pair| pair[0] == "--seconds")
        .map(|pair| pair[1].clone())
        .expect("seconds flag");
    assert_eq!(seconds, opts.seconds.to_string());
    assert!(seconds.parse::<u64>().expect("seconds") <= crate::tile::MAX_TILE_SECONDS);
    let run_dir = argv
        .windows(2)
        .find(|pair| pair[0] == "--run-dir")
        .map(|pair| pair[1].clone())
        .expect("run-dir flag");
    assert_eq!(run_dir, "/tmp/leg-run/product");
    let owned: Vec<u64> = argv
        .windows(2)
        .filter(|pair| pair[0] == "--fixture-owned-space")
        .map(|pair| pair[1].parse().expect("owned SID"))
        .collect();
    assert_eq!(owned, vec![1001, 1002]);
    let starting = argv
        .windows(2)
        .find(|pair| pair[0] == "--fixture-starting-space")
        .map(|pair| pair[1].parse().expect("starting SID"));
    assert_eq!(starting, Some(11));
    // Post-only legs driven by this controller now carry the single
    // created owned SID plus the recorded starting SID, arming the
    // existing product gate (no other argv change).
    let post = test_opts(vec!["focus-h"]);
    let argv = product_argv(
        post.seconds,
        post.preset,
        post.modifier,
        post.focus_follows_cursor,
        product_dir,
        &[2001],
        Some(11),
    );
    let owned: Vec<u64> = argv
        .windows(2)
        .filter(|pair| pair[0] == "--fixture-owned-space")
        .map(|pair| pair[1].parse().expect("owned SID"))
        .collect();
    assert_eq!(owned, vec![2001]);
    let starting = argv
        .windows(2)
        .find(|pair| pair[0] == "--fixture-starting-space")
        .map(|pair| pair[1].parse().expect("starting SID"));
    assert_eq!(starting, Some(11));
    assert!(!argv.iter().any(|arg| arg == "--focus-follows-cursor"));
    let argv = product_argv(
        post.seconds,
        post.preset,
        post.modifier,
        true,
        product_dir,
        &[],
        None,
    );
    assert_eq!(
        argv.iter()
            .filter(|arg| *arg == "--focus-follows-cursor")
            .count(),
        1
    );
}

#[test]
fn fixture_serve_args_all_desktops_only_for_rapid_arms() {
    let run_dir = std::path::Path::new("/tmp/leg-run");
    // Ordinary launches keep the historical shape byte-for-byte.
    assert_eq!(
        fixture_serve_args(run_dir, false),
        vec!["serve", "--dir", "/tmp/leg-run"]
    );
    // Rapid arms add the all-desktops flag exactly once, contiguous with
    // `serve`; the owned run directory is unchanged either way.
    let rapid = fixture_serve_args(run_dir, true);
    assert_eq!(
        rapid,
        vec!["serve", "--all-desktops", "--dir", "/tmp/leg-run"]
    );
    assert_eq!(
        rapid.iter().filter(|arg| *arg == "--all-desktops").count(),
        1
    );
}

#[test]
fn completed_envelope_carries_established_owned_space() {
    let evidence = serde_json::json!({
        "display": 0,
        "n": 2,
        "n_kind": "occupied",
        "n_unreadable_windows": 0,
        "sid": 9001,
        "ordinal": 4,
        "starting_sid": 11,
        "spaces_before": [11, 12, 13],
        "spaces_after": [11, 12, 13, 9001],
    });
    let envelope = completed_envelope(
        vec![serde_json::json!({"chord": "move-left"})],
        None,
        Some(evidence.clone()),
        None,
        serde_json::json!({"clean": true}),
    );
    assert_eq!(envelope["outcome"], "completed");
    assert_eq!(envelope["owned_space"], evidence);
    assert!(envelope.get("corrupt_store").is_none());
    // No owned Space (space-mutating/mixed legs) leaves the key absent.
    let envelope = completed_envelope(vec![], None, None, None, serde_json::json!({"clean": true}));
    assert!(envelope.get("owned_space").is_none());
    let store = serde_json::json!({"outcome": "degraded", "diagnostic": "intent-store: test"});
    let envelope = completed_envelope(
        vec![],
        None,
        None,
        Some(store.clone()),
        serde_json::json!({"clean": true}),
    );
    assert_eq!(envelope["corrupt_store"], store);
}

#[test]
fn owned_run_dir_is_private_and_fresh() {
    let dir = create_owned_run_dir("test").expect("run dir creates");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dir)
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    // A colliding leaf refuses rather than reusing.
    let dir2 = create_owned_run_dir("test").expect("unique leaf creates");
    assert_ne!(dir, dir2);
    let _ = std::fs::remove_dir(&dir);
    let _ = std::fs::remove_dir(&dir2);
}

#[test]
fn scope_is_fixed_to_the_signed_fixture_bundle() {
    assert_eq!(FIXTURE_SCOPE, "io.github.omnitiler.live-fixture");
    assert_eq!(crate::fixture_post::FIXTURE_BUNDLE, FIXTURE_SCOPE);
}

static BUNDLE_TEST_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn bundle_test_parent(tag: &str) -> std::path::PathBuf {
    let id = BUNDLE_TEST_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "fixture-leg-bundle-{tag}-{}-{id}",
        std::process::id()
    ))
}

fn write_test_file(path: &std::path::Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("test directories create");
    }
    std::fs::write(path, contents).expect("test file writes");
}

/// Assemble the signed sibling layout under `parent`: the probe bundle
/// (the controller's own root) plus the fixture sibling, each with its
/// owned marker plus executable. Returns the probe executable path.
fn assemble_sibling_bundles(parent: &std::path::Path) -> std::path::PathBuf {
    let probe_root = parent.join(PRODUCT_BUNDLE_FILE_NAME);
    let probe_exe = probe_root.join(PRODUCT_EXE_REL);
    write_test_file(&probe_exe, "probe");
    write_test_file(
        &probe_root.join(PRODUCT_MARKER_REL),
        &format!("{}\n", crate::BUNDLE_ID),
    );
    let fixture_root = parent.join(FIXTURE_BUNDLE_FILE_NAME);
    write_test_file(&fixture_root.join(FIXTURE_EXE_REL), "fixture");
    write_test_file(
        &fixture_root.join(FIXTURE_MARKER_REL),
        &format!("{FIXTURE_SCOPE}\n"),
    );
    probe_exe
}

#[test]
fn own_bundle_root_pins_app_contents_macos_shape() {
    use std::path::Path;
    assert_eq!(
        own_bundle_root(Path::new(
            "/p/OmniTilerProbe.app/Contents/MacOS/tiler-macos"
        )),
        Some(Path::new("/p/OmniTilerProbe.app").to_path_buf())
    );
    // Developer cargo layout is not a signed bundle layout.
    assert_eq!(
        own_bundle_root(Path::new("/p/target/debug/tiler-macos")),
        None
    );
    // Wrong leaf names refuse.
    assert_eq!(
        own_bundle_root(Path::new(
            "/p/OmniTilerProbe.app/Resources/MacOS/tiler-macos"
        )),
        None
    );
    assert_eq!(
        own_bundle_root(Path::new("/p/OmniTilerProbe.app/Contents/Bin/tiler-macos")),
        None
    );
    assert_eq!(
        own_bundle_root(Path::new(
            "/p/OmniTilerProbe.dir/Contents/MacOS/tiler-macos"
        )),
        None
    );
    assert_eq!(own_bundle_root(Path::new("/tiler-macos")), None);
}

#[test]
fn bundle_paths_resolve_from_signed_exe_layout_regardless_of_cwd() {
    // The parent is a fresh temp directory, never the repository: the
    // resolvers take no working directory, so a LaunchServices launch
    // (whose CWD is not the repo) resolves the same signed siblings.
    let parent = bundle_test_parent("siblings");
    let exe = assemble_sibling_bundles(&parent);
    assert_eq!(
        resolve_product_bundle(&exe, None).expect("product resolves"),
        parent.join(PRODUCT_BUNDLE_FILE_NAME)
    );
    assert_eq!(
        resolve_fixture_bundle(&exe, None).expect("fixture resolves"),
        parent.join(FIXTURE_BUNDLE_FILE_NAME)
    );
    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn bundle_paths_fail_closed_outside_signed_layout() {
    use std::path::Path;
    // Developer binary layout: no bundle root to anchor on, no
    // CWD guess. The refusal names the signed layout, never a
    // missing working directory.
    let exe = Path::new("/repo/target/debug/tiler-macos");
    let fixture_err = resolve_fixture_bundle(exe, None).expect_err("fixture refuses");
    assert!(
        fixture_err.contains("signed bundle layout"),
        "{fixture_err}"
    );
    assert!(!fixture_err.contains("working directory"), "{fixture_err}");
    let product_err = resolve_product_bundle(exe, None).expect_err("product refuses");
    assert!(
        product_err.contains("signed bundle layout"),
        "{product_err}"
    );
    assert!(!product_err.contains("working directory"), "{product_err}");
}

#[test]
fn bundle_paths_refuse_missing_sibling_and_foreign_markers() {
    // Probe bundle only: the missing fixture sibling refuses with the
    // build-recipe guidance (never a bare guess elsewhere).
    let parent = bundle_test_parent("probe-only");
    let probe_root = parent.join(PRODUCT_BUNDLE_FILE_NAME);
    write_test_file(&probe_root.join(PRODUCT_EXE_REL), "probe");
    write_test_file(
        &probe_root.join(PRODUCT_MARKER_REL),
        &format!("{}\n", crate::BUNDLE_ID),
    );
    let exe = probe_root.join(PRODUCT_EXE_REL);
    let err = resolve_fixture_bundle(&exe, None).expect_err("missing sibling refuses");
    assert!(err.contains("fixture bundle missing"), "{err}");
    // Foreign product marker refuses before any effect.
    write_test_file(
        &probe_root.join(PRODUCT_MARKER_REL),
        "com.example.foreign\n",
    );
    let err = resolve_product_bundle(&exe, None).expect_err("foreign marker refuses");
    assert!(err.contains("marker mismatch"), "{err}");
    // Foreign fixture marker refuses the same way.
    let fixture_parent = bundle_test_parent("foreign-fixture");
    let foreign_exe = assemble_sibling_bundles(&fixture_parent);
    let foreign_root = fixture_parent.join(FIXTURE_BUNDLE_FILE_NAME);
    write_test_file(
        &foreign_root.join(FIXTURE_MARKER_REL),
        "com.example.foreign\n",
    );
    let err = resolve_fixture_bundle(&foreign_exe, None).expect_err("foreign fixture refuses");
    assert!(err.contains("marker mismatch"), "{err}");
    // A symlinked fixture bundle path refuses. Creation and assertion
    // gate together (the `live_leg` symlink-segment pattern): Windows
    // symlink creation needs privilege the portable segments do not.
    let link_parent = bundle_test_parent("links");
    let _ = assemble_sibling_bundles(&link_parent);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            link_parent.join(FIXTURE_BUNDLE_FILE_NAME),
            link_parent.join("FixtureLink.app"),
        )
        .expect("test symlink");
        let linked = link_parent.join("FixtureLink.app");
        let err = check_fixture_bundle(&linked).expect_err("symlinked fixture refuses");
        assert!(err.contains("symlink"), "{err}");
    }
    let _ = std::fs::remove_dir_all(&parent);
    let _ = std::fs::remove_dir_all(&fixture_parent);
    let _ = std::fs::remove_dir_all(&link_parent);
}

#[test]
fn bundle_overrides_keep_identity_checks() {
    let parent = bundle_test_parent("overrides");
    let exe = assemble_sibling_bundles(&parent);
    let probe_root = parent.join(PRODUCT_BUNDLE_FILE_NAME);
    let fixture_root = parent.join(FIXTURE_BUNDLE_FILE_NAME);
    // Empty override falls back to the executable-anchored default.
    assert_eq!(
        resolve_product_bundle(&exe, Some("")).expect("empty override falls back"),
        probe_root
    );
    assert_eq!(
        resolve_fixture_bundle(&exe, Some("")).expect("empty override falls back"),
        fixture_root
    );
    // Valid overrides resolve with the same checks applied.
    assert_eq!(
        resolve_product_bundle(&exe, Some(&probe_root.to_string_lossy()))
            .expect("valid product override"),
        probe_root
    );
    assert_eq!(
        resolve_fixture_bundle(&exe, Some(&fixture_root.to_string_lossy()))
            .expect("valid fixture override"),
        fixture_root
    );
    // Override to a marker-less directory refuses (product and fixture).
    let bare = parent.join("Bare.app");
    std::fs::create_dir_all(&bare).expect("bare dir creates");
    let err = resolve_product_bundle(&exe, Some(&bare.to_string_lossy()))
        .expect_err("marker-less product override refuses");
    assert!(err.contains("owned marker"), "{err}");
    let err = resolve_fixture_bundle(&exe, Some(&bare.to_string_lossy()))
        .expect_err("marker-less fixture override refuses");
    assert!(err.contains("owned marker"), "{err}");
    // Missing override path refuses with the build-recipe guidance.
    let missing = parent.join("Missing.app");
    let err = resolve_product_bundle(&exe, Some(&missing.to_string_lossy()))
        .expect_err("missing product override refuses");
    assert!(err.contains("product bundle missing"), "{err}");
    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn preflight_refuses_bad_fixture_bundle_and_signer_before_any_live_effect() {
    use std::cell::Cell;

    let parent = bundle_test_parent("preflight");
    let exe = assemble_sibling_bundles(&parent);
    let signer = "designated => test";
    let read = Cell::new(None::<String>);
    let receipt = parent.join(crate::live_baseline::BASELINE_FILE_NAME);
    let residue = parent.join(crate::live_leg::RESIDUE_FILE_NAME);
    let bundle = preflight_fixture_bundle(&exe, None, signer, |path| {
        read.set(Some(path.to_owned()));
        Ok(signer.to_owned())
    })
    .expect("valid fixture bundle and signer pass");
    assert_eq!(bundle, parent.join(FIXTURE_BUNDLE_FILE_NAME));
    assert_eq!(
        read.take().as_deref(),
        bundle.join(FIXTURE_EXE_REL).to_str()
    );

    // A bad bundle refuses before the signature read, so no live setup,
    // receipt, or pending launch can be reached.
    let missing = parent.join("Missing.app");
    let reads = Cell::new(0);
    let err = preflight_fixture_bundle(&exe, Some(&missing.to_string_lossy()), signer, |_| {
        reads.set(reads.get() + 1);
        Ok(signer.to_owned())
    })
    .unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("fixture bundle missing"), "{err:?}");
    assert_eq!(reads.get(), 0);

    // The signer check is unconditional (lifted from the detached-only
    // arm), so a non-detached arm refuses here before its baseline,
    // receipt, or any pending launch.
    let err =
        preflight_fixture_bundle(&exe, None, signer, |_| Ok("designated => other".to_owned()))
            .unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("designated requirement mismatch"), "{err:?}");

    // The entry point runs this preflight before it can create a leg.
    let source = include_str!("fixture_leg.rs");
    let entry_at = source.find("pub fn run_fixture_leg").expect("entry point");
    let body_at = source.find("fn run_leg_body(").expect("body boundary");
    let entry = &source[entry_at..body_at];
    let preflight_at = entry
        .find("preflight_fixture_bundle(")
        .expect("preflight call");
    let begin_at = entry.find("LiveLeg::begin(").expect("leg begin");
    assert!(preflight_at < begin_at);
    assert!(!receipt.exists() && !residue.exists());

    let _ = std::fs::remove_dir_all(&parent);
}

#[test]
fn retired_float_sequences_arm_refuses_before_any_effect() {
    // The fixture-only held-reply arm is retired: its literal command is no
    // longer a known chord or admission scope, so usage refuses before a
    // baseline, Space, receipt, or launch effect.
    let err = run_fixture_leg(test_opts(vec!["float-sequences"])).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(
        err.1.contains("unknown --chord 'float-sequences'"),
        "{}",
        err.1
    );
    assert_eq!(crate::live_leg::required_scope("float-sequences"), None);
}

#[test]
fn retired_swipe_probe_arm_refuses_before_any_effect() {
    // The standalone macOS 27 swipe probe is retired: its literal chords
    // are no longer known chords or admission scopes, so usage refuses
    // before a baseline, Space, receipt, or launch effect.
    for chord in ["swipe-27", "swipe-27-e1", "swipe-27-fullscreen-host"] {
        let err = run_fixture_leg(test_opts(vec![chord])).unwrap_err();
        assert_eq!(err.0, 2, "{chord}");
        assert!(
            err.1.contains(&format!("unknown --chord '{chord}'")),
            "{}",
            err.1
        );
        assert_eq!(crate::live_leg::required_scope(chord), None, "{chord}");
    }
}

#[test]
fn retired_detached_arm_names_refuse_before_any_effect() {
    for chord in ["detached-away", "detached-away-any"] {
        let err = run_fixture_leg(test_opts(vec![chord])).unwrap_err();
        assert_eq!(err.0, 2, "{chord}");
        assert!(
            err.1.contains(&format!("unknown --chord '{chord}'")),
            "{err:?}"
        );
        assert_eq!(crate::live_leg::required_scope(chord), None, "{chord}");
    }
}

#[test]
fn detached_fullscreen_refuses_mixed_chords_and_incompatible_options() {
    let chord = DETACHED_FULLSCREEN_CHORD;
    let only = run_fixture_leg(test_opts(vec![chord, "focus-h"])).unwrap_err();
    assert_eq!(only.0, 2);
    assert!(only.1.contains("only --chord"), "{only:?}");
    let incompatible = run_fixture_leg(test_opts(vec![chord])).unwrap_err();
    assert_eq!(incompatible.0, 2);
    assert!(
        incompatible.1.contains("--preset authentic"),
        "{incompatible:?}"
    );
}

#[test]
fn born_fullscreen_refuses_mixed_chords_and_incompatible_options() {
    let chord = DETACHED_BORN_FULLSCREEN_CHORD;
    // Compatible (the test_opts default) refuses before any effect.
    let incompatible = run_fixture_leg(test_opts(vec![chord])).unwrap_err();
    assert_eq!(incompatible.0, 2);
    assert!(
        incompatible.1.contains("--preset authentic"),
        "{incompatible:?}"
    );
    // The born chord must run alone even under Authentic.
    let mut mixed = test_opts(vec![chord, "focus-h"]);
    mixed.preset = InputPreset::Authentic;
    let only = run_fixture_leg(mixed).unwrap_err();
    assert_eq!(only.0, 2);
    assert!(only.1.contains("only --chord"), "{only:?}");
    // Hover/corrupt/focus-follows-cursor refuse under Authentic too.
    for arm in ["hover", "corrupt", "ffc"] {
        let mut opts = test_opts(vec![chord]);
        opts.preset = InputPreset::Authentic;
        match arm {
            "hover" => opts.hover_probe = true,
            "corrupt" => opts.corrupt_intent_store = true,
            _ => opts.focus_follows_cursor = true,
        }
        assert_eq!(run_fixture_leg(opts).unwrap_err().0, 2, "{arm}");
    }
}

#[test]
fn detached_fullscreen_runs_both_roles_in_order_and_stops_on_first_failure() {
    use DetachedDisplayRole::{Main, NonMain};
    use serde_json::{Value, json};

    let mut calls = Vec::new();
    let report = run_detached_cases(|role| {
        calls.push(role);
        Ok(json!(role.name()))
    })
    .unwrap();
    assert_eq!(calls, [Main, NonMain]);
    assert_eq!(
        report["cases"],
        json!([
            {"display_role": "main", "report": "main"},
            {"display_role": "non-main", "report": "non-main"},
        ])
    );

    for (failed, expected) in [(Main, &[Main][..]), (NonMain, &[Main, NonMain][..])] {
        calls.clear();
        let (code, body) = run_detached_cases(|role| {
            calls.push(role);
            if role == failed {
                return Err((1, r#"{"teardown":"refused"}"#.to_owned()));
            }
            Ok(json!("restored"))
        })
        .unwrap_err();
        assert_eq!(calls, expected);
        assert_eq!(code, 1);
        let report: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(report["failed_display_role"], failed.name());
        assert_eq!(report["failure"]["teardown"], "refused");
        assert_eq!(
            report["cases"].as_array().unwrap().len(),
            expected.len() - 1
        );
    }
}

#[test]
fn apply_send_usage_refuses_before_any_effect() {
    // Exactly one Compatible send: extra chords, Authentic (which writes
    // holders), and the extra probes refuse as usage before a baseline,
    // Space, or launch effect.
    let extra = test_opts(vec![APPLY_SEND_CHORD, "focus-h"]);
    let err = run_fixture_leg(extra).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("only"), "{}", err.1);
    let mut authentic = test_opts(vec![APPLY_SEND_CHORD]);
    authentic.preset = InputPreset::Authentic;
    let err = run_fixture_leg(authentic).unwrap_err();
    assert_eq!(err.0, 2);
    assert!(err.1.contains("compatible"), "{}", err.1);
    let mut hover = test_opts(vec![APPLY_SEND_CHORD]);
    hover.hover_probe = true;
    assert_eq!(run_fixture_leg(hover).unwrap_err().0, 2);
    let mut corrupt = test_opts(vec![APPLY_SEND_CHORD]);
    corrupt.corrupt_intent_store = true;
    assert_eq!(run_fixture_leg(corrupt).unwrap_err().0, 2);
    // The alias is a controller arm with a space-mutating admission scope
    // (the computed send chord needs it); the post resolver never sees it.
    assert_eq!(
        crate::live_leg::required_scope(APPLY_SEND_CHORD),
        Some(crate::live_leg::AdmissionScope::SpaceMutating)
    );
}

#[test]
fn fixture_burst_usage_refuses_before_any_effect() {
    let setters: [fn(&mut FixtureLegOpts); 3] = [
        |opts| opts.hover_probe = true,
        |opts| opts.corrupt_intent_store = true,
        |opts| opts.focus_follows_cursor = true,
    ];
    for chord in [
        "socket-burst",
        "socket-burst-main",
        "socket-burst-wide",
        "frame-burst",
        "focus-burst",
        "frame-burst-wide",
    ] {
        let mixed = run_fixture_leg(test_opts(vec![chord, "focus-h"])).unwrap_err();
        assert_eq!(mixed.0, 2);
        assert!(mixed.1.contains("only --chord"), "{mixed:?}");
        for set in setters {
            let mut opts = test_opts(vec![chord]);
            set(&mut opts);
            let err = run_fixture_leg(opts).unwrap_err();
            assert_eq!(err.0, 2, "{err:?}");
            assert!(err.1.contains("refuses"), "{err:?}");
        }
        assert_eq!(crate::live_leg::required_scope(chord), None);
        assert!(crate::fixture_post::resolve_fixture_chord(chord).is_none());
    }
    assert!(crate::fixture_post::resolve_fixture_chord("move-right").is_some());
    assert!(crate::fixture_post::resolve_fixture_chord("move-left").is_some());
}

#[test]
fn rapid_usage_refuses_before_any_effect() {
    // Rapid aliases run alone under Compatible with no diagnostic probes;
    // mixed chords, incompatible options, and Authentic (holder writes)
    // refuse at usage before any baseline, Space, or launch effect. The
    // aliases themselves are controller-only: no admission scope and no
    // post-resolver entry (admission rides the derived actual chord).
    for chord in [
        "rapid-numbered",
        "rapid-right-x3",
        "rapid-previous",
        "rapid-burst13-first5",
        "rapid-burst13-first4",
    ] {
        assert!(crate::fixture_rapid::RapidKind::from_chord(chord).is_some());
        let mixed = run_fixture_leg(test_opts(vec![chord, "focus-h"])).unwrap_err();
        assert_eq!(mixed.0, 2, "{mixed:?}");
        assert!(mixed.1.contains("only --chord"), "{mixed:?}");
        for set in [
            |opts: &mut FixtureLegOpts| opts.hover_probe = true,
            |opts: &mut FixtureLegOpts| opts.corrupt_intent_store = true,
            |opts: &mut FixtureLegOpts| opts.focus_follows_cursor = true,
        ] {
            let mut opts = test_opts(vec![chord]);
            set(&mut opts);
            let err = run_fixture_leg(opts).unwrap_err();
            assert_eq!(err.0, 2, "{err:?}");
            assert!(err.1.contains("refuses"), "{err:?}");
        }
        let mut authentic = test_opts(vec![chord]);
        authentic.preset = InputPreset::Authentic;
        let err = run_fixture_leg(authentic).unwrap_err();
        assert_eq!(err.0, 2, "{err:?}");
        assert!(err.1.contains("need --preset compatible"), "{err:?}");
        assert_eq!(crate::live_leg::required_scope(chord), None);
        assert!(crate::fixture_post::resolve_fixture_chord(chord).is_none());
        assert!(crate::fixture_post::resolve_fixture_bound(chord).is_none());
    }
    // The actual posted chords keep their space-mutating scope.
    assert_eq!(
        crate::live_leg::required_scope("select-5"),
        Some(crate::live_leg::AdmissionScope::SpaceMutating)
    );
    assert_eq!(
        crate::live_leg::required_scope("rel-next"),
        Some(crate::live_leg::AdmissionScope::SpaceMutating)
    );
    assert_eq!(
        crate::live_leg::required_scope("prev-toggle"),
        Some(crate::live_leg::AdmissionScope::SpaceMutating)
    );
}

#[test]
fn focus_burst_uses_move_defaults_without_a_wide_variant() {
    // The focus arm reuses the six-window/24-action default and both
    // cadences; it adds no wide variant and no fullscreen/workspace chord.
    assert!(matches!(
        burst_mode(crate::fixture_burst::FOCUS_BURST_CHORD),
        Some(BurstMode::Chords {
            kind: crate::fixture_burst::BurstKind::Focus,
            windows: crate::fixture_burst::BURST_WINDOWS,
            actions: crate::fixture_burst::BURST_ACTIONS,
        })
    ));
    assert!(burst_mode("focus-burst-wide").is_none());
    assert!(matches!(
        burst_mode(crate::fixture_burst::FRAME_BURST_CHORD),
        Some(BurstMode::Chords {
            kind: crate::fixture_burst::BurstKind::Move,
            ..
        })
    ));
    // Both focus chords resolve through the owned-post vocabulary; the
    // burst alias itself stays controller-only.
    assert!(crate::fixture_post::resolve_fixture_chord("focus-right").is_some());
    assert!(crate::fixture_post::resolve_fixture_chord("focus-left").is_some());
    assert!(crate::fixture_post::resolve_fixture_chord("focus-burst").is_none());
}
