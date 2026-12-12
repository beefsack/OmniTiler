//! Offline regressions for the detached fullscreen fixture: captured product
//! evidence replayed through the merged arm's oracles plus pure role and
//! plan coverage.

use super::lifecycle::*;
use super::oracle::*;
use super::*;
use crate::mc_probe::{DisplaySpaces, TopologySnapshot};

fn expect(kind: LegKind) -> Expect {
    Expect {
        output: "macos-display-1".into(),
        surface: 320,
        source: if kind == LegKind::Return { 319 } else { 320 },
        target: if kind == LegKind::Away { 319 } else { 320 },
        pid: 12168,
        wid: 10747,
    }
}
fn dispatch(expect: &Expect, op: &str) -> String {
    format!("{DISPATCH_PREFIX}op={op} {}", expect.tail())
}
fn applied(op: &str) -> String {
    format!("{ACTION_PREFIX}{op} changed=true caffeinate_reaped=false complete=true")
}
fn snapshot(rows: &[(&[u64], u64)]) -> TopologySnapshot {
    TopologySnapshot {
        displays: rows
            .iter()
            .enumerate()
            .map(|(index, (spaces, current))| DisplaySpaces {
                identifier: Some(format!("display-{index}")),
                spaces: spaces.to_vec(),
                current: Some(*current),
            })
            .collect(),
    }
}

#[test]
fn capture3_replay_pins_readiness_dispatch_terminals_and_relative_rows() {
    let head = format!(
        "{}preset=authentic role=ctrl gate=owned detached=armed ",
        crate::workspace_select::FIXTURE_SELECT_READINESS_PREFIX
    );
    let ready = format!("{head}count=2 ordinal=3 ordinal=4");
    assert_eq!(readiness_ordinals(&ready, &head), Ok(vec![3, 4]));
    assert!(readiness_ordinals(&ready.replace("count=2", "count=3"), &head).is_err());
    assert!(readiness_ordinals(&ready.replace("ordinal=4", "ordinal=0"), &head).is_err());
    assert!(readiness_ordinals(&ready.replace("gate=owned", "gate=none"), &head).is_err());
    let away = expect(LegKind::Away);
    let segment = format!("{}\n{}", dispatch(&away, "select-4"), applied("select-4"));
    assert_eq!(away.classify(LegKind::Away, &segment), Ok(1));
    assert!(
        away.classify(
            LegKind::Away,
            &segment.replace("changed=true", "changed=false")
        )
        .is_err()
    );
    assert!(
        away.classify(LegKind::Away, &dispatch(&away, "select-4"))
            .is_err()
    );
    let back = expect(LegKind::Return);
    assert_eq!(
        back.classify(
            LegKind::Return,
            &format!("{}\n{}", dispatch(&back, "select-3"), applied("select-3"))
        ),
        Ok(1)
    );
    let entry = [1, 317, 319];
    row_order(&[1, 317, 320, 319], &entry, Some(320)).unwrap();
    assert!(row_order(&[1, 319, 317, 320], &entry, Some(320)).is_err());
    assert_eq!(ordinal(&[1, 317, 320, 319], 320), Ok(3));
}

#[test]
fn redundant_refusal_is_exact_and_dispatches_nothing() {
    let expect = Expect {
        surface: 337,
        source: 337,
        target: 337,
        pid: 32796,
        wid: 11071,
        ..expect(LegKind::Redundant)
    };
    let refusal = format!(
        "{ACTION_PREFIX}op-1 refused reason={} complete=false",
        expect.reason()
    );
    let segment = format!(
        "{ACTION_PREFIX}workspace-select-2 submitted route=dock-swipe-pinned output=macos-display-1 complete=false\n{ACTION_PREFIX}op-1 observed route=dock-swipe complete=false observed_ms=297\n{refusal}"
    );
    assert_eq!(expect.classify(LegKind::Redundant, &segment), Ok(0));
    assert!(
        expect
            .classify(LegKind::Redundant, &refusal.replace("op-1", "select-3"))
            .is_err()
    );
    assert!(
        expect
            .classify(LegKind::Redundant, &refusal.replace("op-1", "op-0"))
            .is_err()
    );
    assert!(
        expect
            .classify(
                LegKind::Redundant,
                &format!("{DISPATCH_PREFIX}op=op-1 {}\n{segment}", expect.tail())
            )
            .is_err()
    );
    assert!(
        expect
            .classify(
                LegKind::Redundant,
                &segment.replace("surface=337", "surface=319")
            )
            .is_err()
    );
    assert!(
        expect
            .classify(LegKind::Redundant, &format!("{segment}\n{refusal}"))
            .is_err()
    );
}

#[test]
fn native_axes_pin_singletons_omission_proxy_and_direct_focus() {
    let start = snapshot(&[(&[1], 1), (&[156], 156)]);
    assert!(
        other_equal(
            &start,
            &snapshot(&[(&[1, 317, 320, 319], 320), (&[156], 156)]),
            0
        )
        .is_ok()
    );
    assert!(other_equal(&start, &snapshot(&[(&[1], 1), (&[156, 200], 156)]), 0).is_err());
    let retained = AxMember {
        wid: 10747,
        role: "AXWindow".into(),
        subrole: "AXStandardWindow".into(),
        fullscreen: true,
        frame: (0.0, 0.0, 2240.0, 1260.0),
    };
    let sibling = AxMember {
        wid: 10808,
        role: "AXWindow".into(),
        subrole: "AXStandardWindow".into(),
        fullscreen: false,
        frame: (0.0, 0.0, 800.0, 632.0),
    };
    assert!(row_of(&[sibling], 10747).is_none());
    let proxy = AxMember {
        wid: 10815,
        role: "AXWindow".into(),
        subrole: "AXUnknown".into(),
        fullscreen: false,
        frame: (0.0, 0.0, 2240.0, 1260.0),
    };
    assert!(entry_member(&retained, &[proxy], 10747).unwrap().1);
    assert!(
        entry_member(
            &AxMember {
                fullscreen: false,
                ..retained.clone()
            },
            std::slice::from_ref(&retained),
            10747
        )
        .is_err()
    );
    let agreement = crate::focus::FocusAgreement {
        workspace_pid: 12168,
        workspace_bundle: "io.github.omnitiler.live-fixture".into(),
        ax_pid: 12168,
        ax_wid: Some(10747),
        cg_wid_owned: true,
        evidence_route: DIRECT_FOCUS_ROUTE.into(),
    };
    assert!(focus_matches(&agreement, 12168, 10747));
    assert!(!focus_matches(
        &crate::focus::FocusAgreement {
            evidence_route: "slps-front-direct-main".into(),
            ..agreement
        },
        12168,
        10747
    ));
}

fn fenced(pid: u32, wid: u32, kind: &str) -> String {
    format!(
        "tiler-macos tile native-window-write pid={pid} wid={wid} kind={kind} outcome=fenced-no-call\n"
    )
}
fn called(pid: u32, wid: u32, kind: &str) -> String {
    format!("tiler-macos tile native-window-write pid={pid} wid={wid} kind={kind} outcome=called\n")
}
const RUN4_CLOSE_ABSENCE: &str = "tiler-diag stage=close-absence stamp_us=664815 pid=37809 gen=1 obs=4 wid=11328 cg=owned home=unavailable fate=retained-cg-alive covering=0 detached=351 retained=proved\n";
const RUN4_CLOSE_REPORT: &str = "tiler-diag stage=close-report stamp_us=665106 dispatch=4 obs=9 req=4 trace=4 pid=37809 gen=1\n";
const RUN4_REPORT: &str = "tiler-diag stage=report stamp_us=665184 dispatch=4 obs=9 req=4 known=0 foreground=- inventory_complete=1 gap=0\n";
const RUN4_CLOSE_REPLY: &str =
    "tiler-diag stage=close-reply stamp_us=666310 dispatch=4 obs=9 req=4\n";
const RUN4_CONTROLLED: &str =
    "tiler-log seq=110 t=700ms pid=37809 gen=1 ref=4 kind=diag-reply outcome=controlled count=1\n";
/// The exact captured action/dispatch records from run 4 (`:206-244`,
/// `:280-386`, `:427-491`), one line per record and nothing else. The
/// only translation is the historical redundant prose to the product's
/// structured token.
const RUN4_LEG_RECORDS: &str = "\
tiler-macos dev select action=workspace-select-2 submitted route=dock-swipe-pinned output=macos-display-1 complete=false
tiler-macos dev select action=op-1 observed route=dock-swipe complete=false observed_ms=297
tiler-macos dev select action=op-1 refused reason=redundant-select surface=351 member=37809_11328 complete=false
tiler-macos dev select action=workspace-select-3 submitted route=dock-swipe-pinned output=macos-display-1 complete=false
tiler-macos fixture detached-select dispatch op=op-2 output=macos-display-1 source=351 source_kind=fullscreen target=350 target_kind=user member=37809_11328 surface=351
tiler-macos dev select action=op-2 observed route=dock-swipe complete=true observed_ms=949
tiler-macos dev select action=op-2 changed=true caffeinate_reaped=true complete=true
tiler-macos dev select action=workspace-select-2 submitted route=dock-swipe-pinned output=macos-display-1 complete=false
tiler-macos fixture detached-select dispatch op=op-3 output=macos-display-1 source=350 source_kind=user target=351 target_kind=fullscreen member=37809_11328 surface=351
tiler-macos dev select action=op-3 observed route=dock-swipe complete=true observed_ms=581
tiler-macos dev select action=op-3 changed=true caffeinate_reaped=true complete=true";

fn run4_expect(kind: LegKind) -> Expect {
    Expect {
        output: "macos-display-1".into(),
        surface: 351,
        source: if kind == LegKind::Return { 350 } else { 351 },
        target: if kind == LegKind::Away { 350 } else { 351 },
        pid: 37809,
        wid: 11328,
    }
}

#[test]
fn member_write_audit_counts_fenced_no_calls_and_refuses_calls() {
    let audit = scan_writes(&fenced(12168, 10747, "frame"), 12168, 10747).unwrap();
    assert_eq!(
        (audit.records, audit.fenced, audit.kinds.as_slice()),
        (1, 1, ["frame"].as_slice())
    );
    assert!(scan_writes(&called(12168, 10747, "frame-size"), 12168, 10747).is_err());
    assert!(scan_writes(&called(12168, 10747, "frame"), 12168, 10747).is_err());
    assert!(scan_writes(&called(12168, 10747, "focus-public"), 12168, 10747).is_err());
    assert!(scan_writes(&fenced(12168, 10747, "focus-slps"), 12168, 10747).is_ok());
    // A foreign call is not this audit's evidence.
    let mixed = format!(
        "{}{}",
        called(9, 8, "frame-size"),
        fenced(12168, 10747, "frame")
    );
    assert_eq!(scan_writes(&mixed, 12168, 10747).unwrap().records, 1);
}

#[test]
fn member_write_audit_refuses_malformed_unknown_and_incomplete_evidence() {
    let prefix = "tiler-macos tile native-window-write ";
    assert!(
        scan_writes(
            &format!("{prefix}pid=12168 wid=10747 kind=frame-warp outcome=fenced-no-call\n"),
            12168,
            10747
        )
        .is_err()
    );
    assert!(
        scan_writes(
            &format!("{prefix}pid=12168 wid=10747 kind=frame outcome=maybe\n"),
            12168,
            10747
        )
        .is_err()
    );
    assert!(
        scan_writes(
            &format!("{prefix}pid=12168 wid=10747 kind=frame\n"),
            12168,
            10747
        )
        .is_err()
    );
    assert!(
        scan_writes(
            &format!("{prefix}pid=12168 wid=not-decimal kind=frame outcome=called\n"),
            12168,
            10747
        )
        .is_err()
    );
    // Missing, empty, or truncated logs never pass vacuously.
    assert!(scan_writes("", 12168, 10747).is_err());
    assert!(scan_writes(fenced(12168, 10747, "frame").trim_end(), 12168, 10747).is_err());
    // A bare audit marker and a noncanonical separator are audit
    // evidence, never unrelated lines: fail closed without an identity.
    assert!(scan_writes("tiler-macos tile native-window-write\n", 12168, 10747).is_err());
    assert!(
        scan_writes(
            "tiler-macos tile native-window-write\tpid=9 wid=8 kind=frame outcome=called\n",
            12168,
            10747
        )
        .is_err()
    );
    // A duplicate member pair after a foreign-looking leading identity
    // makes the target ambiguous: it must refuse, never pass as foreign.
    assert!(
        scan_writes(
            &format!("{prefix}pid=9 wid=8 kind=frame outcome=called pid=12168 wid=10747\n"),
            12168,
            10747
        )
        .is_err()
    );
    // A fully proved foreign record is ignored even with an unknown token.
    assert!(
        scan_writes(
            &format!("{prefix}pid=9 wid=8 kind=frame-warp outcome=called\n"),
            12168,
            10747
        )
        .is_ok()
    );
}

#[test]
fn startup_settle_seam_requires_member_frame_set_and_counts_later_records() {
    let frame = "tiler-macos tile frame-set pid=12168 wid=10747 revision=2 requested=(8, 38, 2224, 1123) readback=None outcome=fenced exact=false elapsed_ms=3 now_ms=8\n";
    assert_eq!(startup_progress(frame, 12168, 10747), (true, 1));
    assert_eq!(
        startup_progress(
            &format!("{frame}{}", fenced(12168, 10747, "frame")),
            12168,
            10747
        ),
        (true, 2)
    );
    assert_eq!(
        startup_progress(&format!("{frame}{}", fenced(1, 2, "frame")), 12168, 10747),
        (true, 1)
    );
    // An incomplete tail is not a record and does not satisfy the barrier.
    assert!(
        !startup_progress(
            "tiler-macos tile frame-set pid=12168 wid=10747 outcome=fen",
            12168,
            10747
        )
        .0
    );
    assert!(!startup_progress(&frame.replace("wid=10747", "wid=10748"), 12168, 10747).0);
}

#[test]
fn context_barrier_requires_exact_retained_proof_then_correlated_close() {
    // The exact run-4 `:149`/`:157`/`:158` chain: the retained absence,
    // the next close-report of the same pid/gen, then the complete
    // report matched to that dispatch. `close-absence obs=4` and the
    // core `obs=9` are different clocks and are never compared.
    let with_report = format!("{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{RUN4_REPORT}");
    let with_controlled =
        format!("{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{RUN4_CLOSE_REPLY}{RUN4_CONTROLLED}");
    assert!(context_proved(&with_report, 37809, 11328, 351));
    assert!(context_proved(&with_controlled, 37809, 11328, 351));
    // The proof needs the correlation chain, not just one line.
    assert!(!context_proved(RUN4_CLOSE_ABSENCE, 37809, 11328, 351));
    assert!(!context_proved(
        &format!("{RUN4_CLOSE_ABSENCE}{RUN4_REPORT}"),
        37809,
        11328,
        351
    ));
    assert!(!context_proved(
        &format!("{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}"),
        37809,
        11328,
        351
    ));
    assert!(!context_proved(
        &format!("{RUN4_CLOSE_REPORT}{RUN4_REPORT}{RUN4_CLOSE_ABSENCE}"),
        37809,
        11328,
        351
    ));
    // Exact member/surface identity only.
    assert!(!context_proved(&with_report, 37809, 11328, 350));
    assert!(!context_proved(&with_report, 37809, 11329, 351));
    let not_proved = RUN4_CLOSE_ABSENCE.replace("retained=proved", "retained=unknown");
    assert!(!context_proved(
        &format!("{not_proved}{RUN4_CLOSE_REPORT}{RUN4_REPORT}"),
        37809,
        11328,
        351
    ));
    // The next close-report must be the same generation.
    let wrong_generation = format!(
        "{RUN4_CLOSE_ABSENCE}{}{RUN4_REPORT}",
        RUN4_CLOSE_REPORT.replace("gen=1", "gen=2")
    );
    assert!(!context_proved(&wrong_generation, 37809, 11328, 351));
    // A later matching close-report cannot rescue an unrelated one in
    // front of it: the next close-report owns the correlation.
    let unrelated_next = format!(
        "{RUN4_CLOSE_ABSENCE}{}{RUN4_CLOSE_REPORT}{RUN4_REPORT}",
        RUN4_CLOSE_REPORT.replace("gen=1", "gen=2")
    );
    assert!(!context_proved(&unrelated_next, 37809, 11328, 351));
    // The report must match the close-report's dispatch (and clock).
    let wrong_dispatch = format!(
        "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}",
        RUN4_REPORT.replace("dispatch=4", "dispatch=5")
    );
    assert!(!context_proved(&wrong_dispatch, 37809, 11328, 351));
    let wrong_obs = format!(
        "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}",
        RUN4_REPORT.replace("obs=9", "obs=10")
    );
    assert!(!context_proved(&wrong_obs, 37809, 11328, 351));
    // Inventory completeness and gap are part of the proof.
    let incomplete = format!(
        "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}",
        RUN4_REPORT.replace("inventory_complete=1", "inventory_complete=0")
    );
    assert!(!context_proved(&incomplete, 37809, 11328, 351));
    let gapped = format!(
        "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}",
        RUN4_REPORT.replace("gap=0", "gap=1")
    );
    assert!(!context_proved(&gapped, 37809, 11328, 351));
    // A controlled reply must correlate to the same dispatch, not merely
    // share the generation.
    let wrong_reply = format!(
        "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{RUN4_CLOSE_REPLY}{}",
        RUN4_CONTROLLED.replace("ref=4", "ref=5")
    );
    assert!(!context_proved(&wrong_reply, 37809, 11328, 351));
    // An intervening observation of the same member that stops proving
    // this surface invalidates the earlier proof: fail closed.
    let invalidated = format!(
        "{RUN4_CLOSE_ABSENCE}{}{RUN4_CLOSE_REPORT}{RUN4_REPORT}",
        RUN4_CLOSE_ABSENCE.replace("retained=proved", "retained=unknown")
    );
    assert!(!context_proved(&invalidated, 37809, 11328, 351));
    // A prune of the exact member also invalidates it; an unrelated
    // member's prune leaves this proof intact.
    let member_pruned = "tiler-diag stage=close-pruned stamp_us=664900 pid=37809 gen=1 obs=4 id=37809_11328 covering=0\n";
    let pruned = format!("{RUN4_CLOSE_ABSENCE}{member_pruned}{RUN4_CLOSE_REPORT}{RUN4_REPORT}");
    assert!(!context_proved(&pruned, 37809, 11328, 351));
    let foreign_pruned = "tiler-diag stage=close-pruned stamp_us=664900 pid=37809 gen=1 obs=4 id=37809_11329 covering=0\n";
    let untouched = format!("{RUN4_CLOSE_ABSENCE}{foreign_pruned}{RUN4_CLOSE_REPORT}{RUN4_REPORT}");
    assert!(context_proved(&untouched, 37809, 11328, 351));
    for invalidation in [not_proved.as_str(), member_pruned] {
        assert!(!context_proved(
            &format!("{with_report}{invalidation}"),
            37809,
            11328,
            351
        ));
    }
    assert!(context_proved(
        &format!("{with_report}{foreign_pruned}"),
        37809,
        11328,
        351
    ));
    // A mid-flush following line is not a record.
    let partial = format!(
        "{RUN4_CLOSE_ABSENCE}{RUN4_CLOSE_REPORT}{}",
        RUN4_REPORT.trim_end()
    );
    assert!(!context_proved(&partial, 37809, 11328, 351));
}

// Exact product capture for the any-display entry request: stderr lines
// 362-422, starting at the first `seq=224` observation and ending at the
// completed gen-4 indicator render. The only close-absences in it name
// w3=12963 on an ordinary Desktop (`detached=0`), never w0=12939 on the
// detached surface 419.
const ANY_DISPLAY_LIVE: &str = r#"tiler-diag stage=close-absence stamp_us=1459905 pid=84675 gen=1 obs=8 wid=12963 cg=owned home=macos-display-2:space-414 fate=retained-cg-alive covering=1 detached=0 retained=not-attempted
tiler-log seq=225 t=1505ms pid=84675 gen=1 ref=8 kind=domain outcome=topology-adopted count=7
tiler-log seq=226 t=1505ms pid=84675 gen=1 ref=8 kind=observation outcome=applied count=2
tiler-diag stage=close-report stamp_us=1460674 dispatch=8 obs=17 req=8 trace=8 pid=84675 gen=1
tiler-diag stage=report stamp_us=1460812 dispatch=8 obs=17 req=8 known=1 foreground=84675_12939 inventory_complete=1 gap=0
tiler-log seq=227 t=1505ms pid=84675 gen=1 ref=17 kind=diag-report outcome=fg-known-target count=0
tiler-log seq=228 t=1505ms pid=84675 gen=1 ref=17 kind=diag-report-view outcome=complete count=0
tiler-log seq=229 t=1505ms pid=84675 gen=1 ref=17 kind=diag-report-roster outcome=complete count=1
tiler-log seq=230 t=1505ms pid=84675 gen=1 ref=17 kind=diag-close outcome=report-sent count=1460672
tiler-log seq=231 t=1506ms pid=0 gen=0 ref=8 kind=timing-report outcome=host-change count=566
tiler-log seq=232 t=1509ms pid=0 gen=0 ref=8 kind=timing-core outcome=host-change count=2884
tiler-log seq=233 t=1509ms pid=0 gen=0 ref=8 kind=timing-accept outcome=host-change count=45
tiler-diag stage=hold-cover stamp_us=1463969 obs=17 reply=8 req=8 gap=0 fg=84675_12939 members_readable=3 members_unreadable=0 unreadable=none skipped=none roster=complete
tiler-diag stage=close-reply stamp_us=1464248 dispatch=8 obs=17 req=8
tiler-log seq=234 t=1509ms pid=84675 gen=1 ref=8 kind=diag-reply outcome=controlled count=0
tiler-log seq=235 t=1509ms pid=84675 gen=1 ref=8 kind=diag-reply outcome=controlled count=1
tiler-log seq=236 t=1509ms pid=84675 gen=1 ref=8 kind=diag-close outcome=reply-applied count=1464246
tiler-macos dev detached-apply stamp_us=1464388 obs=17 out=macos-display-1 current_known=true desktop=space-417 detached=-/- proof=-
tiler-macos dev detached-apply stamp_us=1464388 obs=17 out=macos-display-2 current_known=true desktop=- detached=macos-display-2/fullscreen-419 proof_sid=419 proof_home=ws-5
tiler-diag stage=batch-queued stamp_us=1464742 dispatch=8 frames=0 ops=0 overlay_skipped=0
tiler-diag stage=focus stamp_us=1464884 id=unavailable cause=positive-close target=unavailable observed=- known=0 report=8 outcome=envelope-absent provenance=retained
tiler-log seq=237 t=1510ms pid=84675 gen=1 ref=8 kind=core-reply outcome=reconcile-accepted count=0
tiler-log seq=238 t=1510ms pid=84675 gen=1 ref=8 kind=close-focus outcome=absent count=0
tiler-log seq=239 t=1510ms pid=0 gen=0 ref=8 kind=diag-focus-close outcome=envelope-absent count=0
tiler-log seq=240 t=1510ms pid=0 gen=0 ref=8 kind=timing-publish outcome=host-change count=1166
tiler-log seq=241 t=1510ms pid=0 gen=0 ref=8 kind=timing-dispatch outcome=applied count=4736
tiler-diag stage=batch-done stamp_us=1477758 pid=84675 worker_obs=8 first=0 cmds=0 readback=snapshot traces=none
tiler-log seq=242 t=1522ms pid=84675 gen=1 ref=0 kind=timing-observe outcome=snapshot count=12872
tiler-log seq=243 t=1543ms pid=84675 gen=1 ref=9 kind=observation outcome=published count=2
tiler-log seq=244 t=1543ms pid=0 gen=0 ref=9 kind=timing-intake outcome=host-change count=0
tiler-log seq=245 t=1543ms pid=0 gen=0 ref=9 kind=timing-queue outcome=host-change count=71
tiler-log seq=246 t=1543ms pid=84675 gen=1 ref=9 kind=observation outcome=non-domain-omitted count=1
tiler-diag stage=close-absence stamp_us=1498807 pid=84675 gen=1 obs=9 wid=12963 cg=owned home=macos-display-2:space-414 fate=retained-cg-alive covering=1 detached=0 retained=not-attempted
tiler-log seq=247 t=1544ms pid=84675 gen=1 ref=9 kind=observation outcome=applied count=2
tiler-diag stage=close-report stamp_us=1499675 dispatch=9 obs=18 req=9 trace=9 pid=84675 gen=1
tiler-diag stage=report stamp_us=1499806 dispatch=9 obs=18 req=9 known=1 foreground=84675_12939 inventory_complete=1 gap=0
tiler-log seq=248 t=1544ms pid=84675 gen=1 ref=18 kind=diag-report outcome=fg-known-target count=0
tiler-log seq=249 t=1544ms pid=84675 gen=1 ref=18 kind=diag-report-view outcome=complete count=0
tiler-log seq=250 t=1544ms pid=84675 gen=1 ref=18 kind=diag-report-roster outcome=complete count=1
tiler-log seq=251 t=1544ms pid=84675 gen=1 ref=18 kind=diag-close outcome=report-sent count=1499673
tiler-log seq=252 t=1545ms pid=0 gen=0 ref=9 kind=timing-report outcome=host-change count=540
tiler-log seq=253 t=1549ms pid=0 gen=0 ref=9 kind=timing-core outcome=host-change count=4170
tiler-diag stage=hold-cover stamp_us=1504316 obs=18 reply=9 req=9 gap=0 fg=84675_12939 members_readable=3 members_unreadable=0 unreadable=none skipped=none roster=complete
tiler-diag stage=close-reply stamp_us=1504544 dispatch=9 obs=18 req=9
tiler-log seq=254 t=1549ms pid=0 gen=0 ref=9 kind=timing-accept outcome=host-change count=121
tiler-macos dev detached-apply stamp_us=1504714 obs=18 out=macos-display-1 current_known=true desktop=space-417 detached=-/- proof=-
tiler-macos dev detached-apply stamp_us=1504714 obs=18 out=macos-display-2 current_known=true desktop=- detached=macos-display-2/fullscreen-419 proof_sid=419 proof_home=ws-5
tiler-log seq=255 t=1549ms pid=84675 gen=1 ref=9 kind=diag-reply outcome=controlled count=0
tiler-log seq=256 t=1549ms pid=84675 gen=1 ref=9 kind=diag-reply outcome=controlled count=1
tiler-log seq=257 t=1549ms pid=84675 gen=1 ref=9 kind=diag-close outcome=reply-applied count=1504521
tiler-diag stage=batch-queued stamp_us=1505039 dispatch=9 frames=0 ops=0 overlay_skipped=0
tiler-diag stage=focus stamp_us=1505246 id=unavailable cause=positive-close target=unavailable observed=- known=0 report=9 outcome=envelope-absent provenance=retained
tiler-log seq=258 t=1550ms pid=84675 gen=1 ref=9 kind=core-reply outcome=reconcile-accepted count=0
tiler-log seq=259 t=1550ms pid=84675 gen=1 ref=9 kind=close-focus outcome=absent count=0
tiler-log seq=260 t=1550ms pid=0 gen=0 ref=9 kind=diag-focus-close outcome=envelope-absent count=0
tiler-log seq=261 t=1550ms pid=0 gen=0 ref=9 kind=timing-publish outcome=host-change count=1129
tiler-log seq=262 t=1550ms pid=0 gen=0 ref=9 kind=timing-dispatch outcome=applied count=6023
tiler-diag stage=batch-done stamp_us=1527632 pid=84675 worker_obs=9 first=0 cmds=0 readback=snapshot traces=none
tiler-log seq=263 t=1572ms pid=84675 gen=1 ref=0 kind=timing-observe outcome=snapshot count=22335
tiler-macos dev detached-projection stamp_us=1606423 output=macos-display-2 sid=419 reason=projection-rendered-detached
tiler-macos dev indicator rows=7 current=2 occupied=2 unknown=0 trailing=0 generation=4 groups=macos-display-2:detached:2:1,2,3,4:1,2,3,4;macos-display-1:desktop:2:1,2,3:1,2,3 complete=true
"#;

// Projection of the earlier windowed home binding onto the current
// diagnostic record shape.
const ANY_DISPLAY_HOME_MAPPING: &str = "tiler-macos dev detached-apply stamp_us=895607 obs=12 out=macos-display-2 current_known=true desktop=space-414 logical=ws-5 detached=-/- proof=-\n";

#[test]
fn complete_inventory_binds_home_without_a_hold() {
    // Signed refusal capture: no held scope was needed. Add only the
    // applied binding field to the exact windowed observation.
    let trace = concat!(
        "tiler-diag stage=report stamp_us=40507 dispatch=2 obs=5 req=2 known=1 foreground=47406_14131 inventory_complete=1 gap=0\n",
        "tiler-diag stage=hold-cover stamp_us=41501 obs=5 reply=2 req=2 gap=0 fg=47406_14131 members_readable=1 members_unreadable=0 unreadable=none skipped=none roster=complete\n",
        "tiler-macos dev detached-apply stamp_us=41625 obs=5 out=macos-display-1 current_known=true desktop=space-491 logical=ws-3 detached=-/- proof=-\n",
    );
    assert_eq!(
        retained_home_logical(trace, "macos-display-1", 491),
        Ok(Some("ws-3"))
    );
}

// Legacy main-display capture (signed-5 product): the retained-absence
// chain plus a later live foreground chain, so the branch choice is
// observable on the same span.
const LEGACY_HOME_MAPPING: &str = "tiler-macos dev detached-apply stamp_us=1029203 obs=11 out=macos-display-1 current_known=true desktop=space-403 logical=ws-2 detached=-/- proof=-\n";
const LEGACY_ABSENCE: &str = "tiler-diag stage=close-absence stamp_us=1247421 pid=79768 gen=1 obs=6 wid=12703 cg=owned home=unavailable fate=retained-cg-alive covering=0 detached=405 retained=proved\n";
const LEGACY_CLOSE_REPORT: &str = "tiler-diag stage=close-report stamp_us=1247676 dispatch=6 obs=13 req=5 trace=6 pid=79768 gen=1\n";
const LEGACY_REPORT: &str = "tiler-diag stage=report stamp_us=1247743 dispatch=6 obs=13 req=5 known=0 foreground=- inventory_complete=1 gap=0\n";
const LEGACY_INDICATOR: &str = "tiler-macos dev indicator rows=4 current=1 occupied=1 unknown=0 trailing=0 generation=4 groups=macos-display-2:desktop:1:1:1;macos-display-1:detached:2:1,2,3:1,2,3 complete=true\n";
const LEGACY_LIVE_CLOSE_REPORT: &str = "tiler-diag stage=close-report stamp_us=2284078 dispatch=7 obs=14 req=6 trace=7 pid=79768 gen=1\n";
const LEGACY_LIVE_REPORT: &str = "tiler-diag stage=report stamp_us=2284218 dispatch=7 obs=14 req=6 known=1 foreground=79768_12703 inventory_complete=1 gap=0\n";
const LEGACY_LIVE_HOLD: &str = "tiler-diag stage=hold-cover stamp_us=2286674 obs=14 reply=7 req=6 gap=0 fg=79768_12703 members_readable=1 members_unreadable=0 unreadable=none skipped=none roster=complete\n";
const LEGACY_LIVE_APPLY: &str = "tiler-macos dev detached-apply stamp_us=2287440 obs=14 out=macos-display-1 current_known=true desktop=- detached=macos-display-1/fullscreen-405 proof_sid=405 proof_home=ws-2\n";

#[test]
fn any_display_capture_selects_the_live_member_branch() {
    // No retained-absence chain exists for w0 on the detached surface;
    // the only absences name the unrelated w3.
    assert!(!context_proved(ANY_DISPLAY_LIVE, 84675, 12939, 419));
    assert!(!context_proved(ANY_DISPLAY_LIVE, 84675, 12963, 419));
    assert_eq!(
        retained_home_logical(ANY_DISPLAY_HOME_MAPPING, "macos-display-2", 414),
        Ok(Some("ws-5"))
    );
    assert_eq!(
        entry_context_proved(
            ANY_DISPLAY_LIVE,
            ANY_DISPLAY_HOME_MAPPING,
            84675,
            12939,
            419,
            "macos-display-2",
            414,
            2,
            true
        ),
        Ok(Some(EntryContextProof {
            branch: EntryContextBranch::LiveMember,
            home: Some("ws-5".to_owned()),
        }))
    );
    let live = |span: &str, home: &str, ordinal: u32, present: bool| {
        live_member_proved(
            span,
            84675,
            12939,
            419,
            "macos-display-2",
            home,
            ordinal,
            present,
        )
    };
    assert_eq!(live(ANY_DISPLAY_LIVE, "ws-5", 2, true), Ok(true));
    // The fixture's own same-poll readback must see the member.
    assert_eq!(live(ANY_DISPLAY_LIVE, "ws-5", 2, false), Ok(false));
    // `proof_home` must be the fixture's independently established home.
    assert_eq!(live(ANY_DISPLAY_LIVE, "ws-4", 2, true), Ok(false));
    // The indicator must render the detached Home on the home ordinal.
    assert_eq!(live(ANY_DISPLAY_LIVE, "ws-5", 3, true), Ok(false));
    let desktop_indicator =
        ANY_DISPLAY_LIVE.replace("macos-display-2:detached:2", "macos-display-2:desktop:2");
    assert_eq!(live(&desktop_indicator, "ws-5", 2, true), Ok(false));
    let no_indicator = ANY_DISPLAY_LIVE.replace(
            "tiler-macos dev indicator rows=7 current=2 occupied=2 unknown=0 trailing=0 generation=4 groups=macos-display-2:detached:2:1,2,3,4:1,2,3,4;macos-display-1:desktop:2:1,2,3:1,2,3 complete=true\n",
            "",
        );
    assert_eq!(live(&no_indicator, "ws-5", 2, true), Ok(false));
    // Exact foreground only.
    let wrong_foreground =
        ANY_DISPLAY_LIVE.replace("foreground=84675_12939", "foreground=84675_12963");
    assert_eq!(live(&wrong_foreground, "ws-5", 2, true), Ok(false));
    // The joined apply must name the exact surface and home.
    let missing_home = ANY_DISPLAY_LIVE.replace("proof_sid=419 proof_home=ws-5", "proof_sid=419");
    assert_eq!(live(&missing_home, "ws-5", 2, true), Ok(false));
    let wrong_sid = ANY_DISPLAY_LIVE.replace("proof_sid=419", "proof_sid=420");
    assert_eq!(live(&wrong_sid, "ws-5", 2, true), Ok(false));
    // A w0 absence inside the live observation snapshot is contradictory
    // even when it claims an ordinary Desktop, so the branches never mix.
    let injected = ANY_DISPLAY_LIVE.replace(
            "tiler-diag stage=close-report stamp_us=1499675 dispatch=9 obs=18 req=9 trace=9 pid=84675 gen=1",
            "tiler-diag stage=close-absence stamp_us=1499000 pid=84675 gen=1 obs=9 wid=12939 cg=owned home=macos-display-2:space-414 fate=retained-cg-alive covering=1 detached=0 retained=not-attempted\ntiler-diag stage=close-report stamp_us=1499675 dispatch=9 obs=18 req=9 trace=9 pid=84675 gen=1",
        );
    assert_eq!(live(&injected, "ws-5", 2, true), Ok(false));
    // Any w0 absence against the detached surface refutes it, whatever
    // its retained verdict.
    let surface_absence = ANY_DISPLAY_LIVE.replace(
            "tiler-macos dev detached-projection",
            "tiler-diag stage=close-absence stamp_us=1600000 pid=84675 gen=1 obs=9 wid=12939 cg=owned home=unavailable fate=retained-cg-alive covering=0 detached=419 retained=not-attempted\ntiler-macos dev detached-projection",
        );
    assert_eq!(live(&surface_absence, "ws-5", 2, true), Ok(false));
    // The unrelated w3 absence cannot stand in for w0: relabelling it as
    // w0 makes this same snapshot contradictory.
    let relabelled = ANY_DISPLAY_LIVE.replace("wid=12963", "wid=12939");
    assert_eq!(live(&relabelled, "ws-5", 2, true), Ok(false));
    // The home mapping is exact and unambiguous.
    assert_eq!(
        retained_home_logical(ANY_DISPLAY_HOME_MAPPING, "macos-display-1", 414),
        Ok(None)
    );
    assert_eq!(
        retained_home_logical(ANY_DISPLAY_HOME_MAPPING, "macos-display-2", 417),
        Ok(None)
    );
    let unavailable = ANY_DISPLAY_HOME_MAPPING.replace("logical=ws-5", "logical=unavailable");
    assert_eq!(
        retained_home_logical(&unavailable, "macos-display-2", 414),
        Ok(None)
    );
    let detached_only = ANY_DISPLAY_HOME_MAPPING.replace(
            "out=macos-display-2 current_known=true desktop=space-414 logical=ws-5 detached=-/- proof=-",
            "out=macos-display-2 current_known=true desktop=- detached=macos-display-2/fullscreen-419 proof_sid=419 proof_home=ws-5",
        );
    assert_eq!(
        retained_home_logical(&detached_only, "macos-display-2", 414),
        Ok(None)
    );
    let conflicting = format!(
        "{ANY_DISPLAY_HOME_MAPPING}{}",
        ANY_DISPLAY_HOME_MAPPING.replace("logical=ws-5", "logical=ws-2")
    );
    assert!(retained_home_logical(&conflicting, "macos-display-2", 414).is_err());
    let entry = |span: &str, home_span: &str| {
        entry_context_proved(
            span,
            home_span,
            84675,
            12939,
            419,
            "macos-display-2",
            414,
            2,
            true,
        )
    };
    assert_eq!(entry(ANY_DISPLAY_LIVE, ""), Ok(None));
    assert!(entry(ANY_DISPLAY_LIVE, &conflicting).is_err());
    let malformed = format!("{ANY_DISPLAY_LIVE}{INDICATOR_PREFIX}bad complete=true\n");
    assert!(entry(&malformed, ANY_DISPLAY_HOME_MAPPING).is_err());

    for (field, invalid) in [
        ("trace=9 pid=84675 gen=1", "trace=9 pid=84675"),
        ("req=9 gap=0 fg=", "req=9 gap=1 fg="),
        ("members_readable=3", "members_readable=0"),
    ] {
        assert_eq!(
            live(&ANY_DISPLAY_LIVE.replace(field, invalid), "ws-5", 2, true),
            Ok(false)
        );
    }
    let prune = "tiler-diag stage=close-pruned pid=84675 gen=1 obs=9 id=84675_12939 covering=0\n";
    assert_eq!(
        live(&format!("{ANY_DISPLAY_LIVE}{prune}"), "ws-5", 2, true),
        Ok(false)
    );
}

#[test]
fn legacy_main_capture_keeps_the_retained_absence_branch() {
    let with_live = [
        LEGACY_ABSENCE,
        LEGACY_CLOSE_REPORT,
        LEGACY_REPORT,
        LEGACY_INDICATOR,
        LEGACY_LIVE_CLOSE_REPORT,
        LEGACY_LIVE_REPORT,
        LEGACY_LIVE_HOLD,
        LEGACY_LIVE_APPLY,
    ]
    .concat();
    assert_eq!(
        entry_context_proved(
            &with_live,
            LEGACY_HOME_MAPPING,
            79768,
            12703,
            405,
            "macos-display-1",
            403,
            2,
            true
        ),
        Ok(Some(EntryContextProof {
            branch: EntryContextBranch::RetainedAbsence,
            home: None,
        }))
    );
    // The later live chain cannot override the published absence.
    assert_eq!(
        live_member_proved(
            &with_live,
            79768,
            12703,
            405,
            "macos-display-1",
            "ws-2",
            2,
            true
        ),
        Ok(false)
    );
    // Without that absence the live report still has only a stale render.
    let without_absence = [
        LEGACY_CLOSE_REPORT,
        LEGACY_REPORT,
        LEGACY_INDICATOR,
        LEGACY_LIVE_CLOSE_REPORT,
        LEGACY_LIVE_REPORT,
        LEGACY_LIVE_HOLD,
        LEGACY_LIVE_APPLY,
    ]
    .concat();
    assert_eq!(
        retained_home_logical(LEGACY_HOME_MAPPING, "macos-display-1", 403),
        Ok(Some("ws-2"))
    );
    assert_eq!(
        live_member_proved(
            &without_absence,
            79768,
            12703,
            405,
            "macos-display-1",
            "ws-2",
            2,
            true
        ),
        Ok(false)
    );
    // A complete post-report render allows the live branch instead.
    let without_absence = format!("{without_absence}{LEGACY_INDICATOR}");
    assert_eq!(
        entry_context_proved(
            &without_absence,
            LEGACY_HOME_MAPPING,
            79768,
            12703,
            405,
            "macos-display-1",
            403,
            2,
            true
        ),
        Ok(Some(EntryContextProof {
            branch: EntryContextBranch::LiveMember,
            home: Some("ws-2".to_owned()),
        }))
    );
}

#[test]
fn away_return_fast_refusal_seam_accepts_only_complete_refusals() {
    assert!(
        complete_refusal(&format!(
            "{ACTION_PREFIX}op-2 refused reason=x complete=false\n"
        ))
        .is_some()
    );
    assert!(
        complete_refusal(&format!(
            "{ACTION_PREFIX}op-2 refused reason=x complete=false"
        ))
        .is_none()
    );
    assert!(
        complete_refusal(&format!(
            "{ACTION_PREFIX}workspace-select-3 submitted route=dock-swipe complete=false\n"
        ))
        .is_none()
    );
    assert!(
        complete_refusal(&format!(
            "{ACTION_PREFIX}op-2 changed=true caffeinate_reaped=false complete=true\n"
        ))
        .is_none()
    );
    // A complete refusal appended after the first success line still
    // refuses the settled Away/Return segment; the same segment without
    // it classifies.
    let away = expect(LegKind::Away);
    let back = expect(LegKind::Return);
    let refusal = format!("{ACTION_PREFIX}op-9 refused reason=x complete=false\n");
    let away_ok = format!("{}\n{}", dispatch(&away, "select-4"), applied("select-4"));
    let return_ok = format!("{}\n{}", dispatch(&back, "select-3"), applied("select-3"));
    assert_eq!(away.classify(LegKind::Away, &away_ok), Ok(1));
    assert_eq!(back.classify(LegKind::Return, &return_ok), Ok(1));
    assert!(
        away.classify(LegKind::Away, &format!("{away_ok}\n{refusal}"))
            .is_err()
    );
    assert!(
        back.classify(LegKind::Return, &format!("{return_ok}\n{refusal}"))
            .is_err()
    );
}

#[test]
fn accepted_audit_requires_clean_terminal_evidence() {
    assert!(terminal_clean(&json!({"shutdown_clean": true, "workers_failed": 0})).is_ok());
    assert!(terminal_clean(&json!({"shutdown_clean": false, "workers_failed": 0})).is_err());
    assert!(terminal_clean(&json!({"shutdown_clean": true, "workers_failed": 1})).is_err());
    assert!(terminal_clean(&json!({"shutdown_clean": true})).is_err());
    assert!(terminal_clean(&json!({})).is_err());
}

#[test]
fn run4_capture_replays_all_three_legs_from_verbatim_records() {
    let lines: Vec<&str> = RUN4_LEG_RECORDS.lines().collect();
    assert_eq!(lines.len(), 11);
    assert_eq!(
        run4_expect(LegKind::Redundant).classify(LegKind::Redundant, &lines[0..3].join("\n")),
        Ok(0)
    );
    assert_eq!(
        run4_expect(LegKind::Away).classify(LegKind::Away, &lines[3..7].join("\n")),
        Ok(1)
    );
    assert_eq!(
        run4_expect(LegKind::Return).classify(LegKind::Return, &lines[7..11].join("\n")),
        Ok(1)
    );
    // The historical prose refusal is no longer the accepted token.
    let prose = lines[0..3].join("\n").replace(
            "redundant-select surface=351 member=37809_11328",
            "redundant detached fullscreen selection: physical current fullscreen surface 351 is the frozen destination and member 37809_11328 is still on it; no dispatch",
        );
    assert!(
        run4_expect(LegKind::Redundant)
            .classify(LegKind::Redundant, &prose)
            .is_err()
    );
}

#[test]
fn captured_startup_writes_are_fenced_or_excluded_by_the_boundary() {
    // Run 4 `:77-78` is the fenced pair, remapped to the centralized
    // grammar: a proved no-call.
    let run4 = fenced(37809, 11328, "frame");
    let audit = scan_writes(&run4, 37809, 11328).unwrap();
    assert_eq!((audit.records, audit.fenced), (1, 1));
    // Runs 1 and 2 `:72-73` executed a real size leg on windowed w0. The
    // equivalent record refuses inside the span, and the B1 boundary
    // (which starts after the settled startup record) excludes it.
    for (pid, wid) in [(29325, 10945), (32796, 11071)] {
        let startup = called(pid, wid, "frame-size");
        assert!(
            scan_writes(&startup, pid, wid).is_err(),
            "a startup size call inside the span must refuse"
        );
        let boundary = complete_len(&startup);
        let raw = format!("{startup}{}", fenced(pid, wid, "frame"));
        assert_eq!(
            scan_writes(&raw[boundary as usize..], pid, wid)
                .unwrap()
                .fenced,
            1
        );
    }
}

#[test]
fn complete_span_refuses_shrunk_or_partial_tail_offsets() {
    // A previous span offset is only usable while it still lands on the
    // file and before the current last complete record.
    let raw = "one\ntwo\npartial";
    assert_eq!(complete_span(raw, 0).unwrap(), ("one\ntwo\n", 8));
    assert_eq!(complete_span("one\n", 0).unwrap(), ("one\n", 4));
    assert_eq!(
        complete_span("one\n", 5).unwrap_err(),
        "product stderr shrank"
    );
    assert_eq!(
        complete_span("one\ntw", 6).unwrap_err(),
        "product stderr rewound to a partial line"
    );
    assert_eq!(
        complete_span("é\n", 1).unwrap_err(),
        "product stderr slice is not a char boundary"
    );
}

#[test]
fn phases_stay_monotonic() {
    let mut phases = Phases::start();
    phases.mark("a").unwrap();
    phases.mark("b").unwrap();
    assert!(
        phases.value()[1]["at_ms"].as_u64().unwrap()
            >= phases.value()[0]["at_ms"].as_u64().unwrap()
    );
}

#[test]
fn fallback_exit_is_never_acceptance_success() {
    // B2: restoration-only fallback fails the run even though every
    // measured leg passed; only a proved retirement is acceptance.
    assert_eq!(acceptance_exit("retired", false), Ok(()));
    assert!(acceptance_exit("fallback", true).is_err());
    assert!(acceptance_exit("fallback", false).is_err());
    assert!(acceptance_exit("none", false).is_err());
}

#[test]
fn post_sid_entry_failure_keeps_active_exit_eligibility() {
    // Entry proved the surface, then a later entry or measurement step
    // failed. The recorded SID survives into teardown, so the active
    // exit is still attempted once the product absence is proved.
    assert_eq!(active_exit(true, Some(500)), Some(500));
    // Without the absence proof the same SID is reported blocked by the
    // caller, never silently treated as no entry.
    assert_eq!(active_exit(false, Some(500)), None);
    assert_eq!(active_exit(true, None), None);
    assert_eq!(active_exit(false, None), None);
}

#[test]
fn recovery_gate_quiesces_once_and_refuses_unproved_absence() {
    // B4: the whole native owner job is bounded at 30 s, and a refused
    // product-absence proof is cached so no later recovery MC can run.
    const {
        assert!(
            TERMINAL_WAIT_MS >= 30_000,
            "terminal bound must cover the owner job"
        )
    };
    let mut gate = RecoveryGate::new();
    let mut attempts = 0;
    assert!(!gate.attempt(|| {
        attempts += 1;
        Err("owned product still present".to_owned())
    }));
    assert!(
        !gate.attempt(|| {
            attempts += 1;
            Ok(())
        }),
        "a cached refusal never retries into a proof"
    );
    assert_eq!(attempts, 1);
    assert_eq!(gate.evidence()["proved"], json!(false));
    let mut proved = RecoveryGate::new();
    assert!(proved.attempt(|| Ok(())));
    assert_eq!(proved.evidence()["proved"], json!(true));
}

fn indicator_row(
    position: usize,
    ordinal: usize,
    output: &str,
    current: bool,
    detached: bool,
    selectable: bool,
) -> crate::workspace_indicator::IndicatorRow {
    crate::workspace_indicator::IndicatorRow {
        position,
        ordinal,
        sid: position as u64,
        current,
        detached_current: detached,
        occupancy: crate::workspace_indicator::SpaceOccupancy::Empty,
        selectable,
        representative: None,
        core: Some(crate::workspace_indicator::CoreRowTarget {
            output: output.to_owned(),
            workspace: format!("workspace-{output}-{ordinal}"),
            native_binding: Some(format!("space-{}", 100 + position)),
            spare: false,
        }),
        fullscreen: None,
    }
}

fn two_output_groups(pinned: &str) -> String {
    format!("{pinned};macos-display-2:desktop:1:1:1")
}

fn indicator_line(groups: &str) -> String {
    format!(
        "{INDICATOR_PREFIX}rows=5 current=2 occupied=0 unknown=0 trailing=0 generation=7 groups={groups} complete=true\n"
    )
}

fn parsed(line: &str) -> IndicatorRecord {
    latest_indicator_record(line)
        .unwrap()
        .expect("one complete record")
}

/// Offline replay through the product's own assembly + formatter: the
/// emitted group grammar must be exactly what the fixture oracle parses.
#[test]
fn indicator_groups_trace_replays_through_the_product_renderer() {
    let home = vec![
        indicator_row(1, 1, "macos-display-1", false, false, true),
        indicator_row(2, 2, "macos-display-1", true, false, true),
        indicator_row(3, 3, "macos-display-1", false, false, true),
        indicator_row(4, 4, "macos-display-1", false, false, true),
        indicator_row(5, 1, "macos-display-2", true, false, true),
    ];
    let rendered = crate::tile::assemble_segment_rows(&home, None, &[], &[], 7, 3);
    assert_eq!(
        crate::tile::render_groups(&home, &rendered).to_string(),
        "macos-display-1:desktop:2:1,2,3,4:1,2,3,4;macos-display-2:desktop:1:1:1"
    );
    let detached = vec![
        indicator_row(1, 1, "macos-display-1", false, false, true),
        indicator_row(2, 2, "macos-display-1", true, true, true),
        indicator_row(3, 3, "macos-display-1", false, false, true),
        indicator_row(4, 4, "macos-display-1", false, false, true),
        indicator_row(5, 1, "macos-display-2", true, false, true),
    ];
    let rendered = crate::tile::assemble_segment_rows(&detached, None, &[], &[], 8, 3);
    assert_eq!(
        crate::tile::render_groups(&detached, &rendered).to_string(),
        "macos-display-1:detached:2:1,2,3,4:1,2,3,4;macos-display-2:desktop:1:1:1"
    );
    // A past-nine pinned row stays visible but leaves the selectable list.
    let disabled = vec![
        indicator_row(1, 1, "macos-display-1", true, false, true),
        indicator_row(2, 10, "macos-display-1", false, false, false),
    ];
    let rendered = crate::tile::assemble_segment_rows(&disabled, None, &[], &[], 9, 3);
    assert_eq!(
        crate::tile::render_groups(&disabled, &rendered).to_string(),
        "macos-display-1:desktop:1:1,10:1"
    );
    // The emitted record parses back through the oracle grammar.
    let line = indicator_line(&crate::tile::render_groups(&home, &rendered_of(&home)).to_string());
    assert!(matches!(parsed(&line), IndicatorRecord::Render { .. }));
}

fn rendered_of(rows: &[crate::workspace_indicator::IndicatorRow]) -> Vec<crate::ffi::SegmentRow> {
    crate::tile::assemble_segment_rows(rows, None, &[], &[], 7, 3)
}

#[test]
fn born_baseline_is_exact_ordinal_zero_witness() {
    // Slotless born row: the render witness is desktop:0 with the
    // ordinal-0 segment in both lists, never detached:<home>.
    let born_groups = "macos-display-1:desktop:0:0,1,2,3,4:0,1,2,3,4";
    let baseline = IndicatorBaseline::read_born(
        &parsed(&indicator_line(&two_output_groups(born_groups))),
        "macos-display-1",
        2,
        2,
        4,
    )
    .unwrap();
    // The homed witness refuses as a born baseline.
    assert!(
        IndicatorBaseline::read_born(
            &parsed(&indicator_line(&two_output_groups(
                "macos-display-1:detached:2:0,1,2,3,4:0,1,2,3,4",
            ))),
            "macos-display-1",
            2,
            2,
            4,
        )
        .is_err()
    );
    let record = parsed(&indicator_line(&two_output_groups(born_groups)));
    baseline
        .phase(&record, "macos-display-1", "desktop", 0)
        .unwrap();
    assert!(
        baseline
            .phase(&record, "macos-display-1", "detached", 2)
            .is_err()
    );
    // detached:0 stays unparseable.
    assert!(
        indicator_record(&indicator_line(&two_output_groups(
            "macos-display-1:detached:0:0,1,2,3,4:0,1,2,3,4",
        )))
        .is_err()
    );
}

#[test]
fn indicator_oracle_replays_baseline_entry_away_and_return() {
    let baseline = IndicatorBaseline::read(
        &parsed(&indicator_line(&two_output_groups(
            "macos-display-1:desktop:2:1,2,3,4:1,2,3,4",
        ))),
        "macos-display-1",
        2,
        2,
        4,
    )
    .unwrap();
    assert_eq!(baseline.groups.len(), 2);
    for (groups, kind, current) in [
        ("macos-display-1:detached:2:1,2,3,4:1,2,3,4", "detached", 2),
        ("macos-display-1:desktop:4:1,2,3,4:1,2,3,4", "desktop", 4),
        ("macos-display-1:detached:2:1,2,3,4:1,2,3,4", "detached", 2),
    ] {
        let phase = baseline
            .phase(
                &parsed(&indicator_line(&two_output_groups(groups))),
                "macos-display-1",
                kind,
                current,
            )
            .unwrap();
        assert_eq!(phase.len(), 2);
        let pinned = phase
            .iter()
            .find(|group| group.output == "macos-display-1")
            .unwrap();
        assert_eq!(pinned.kind, kind);
        assert_eq!(pinned.current, current);
        assert_eq!(pinned.visible, [1, 2, 3, 4]);
    }
    // Legitimate spare/ring evolution may add a pinned row; both owned
    // Desktops stay visible and selectable and the other display is
    // untouched.
    let grown = baseline
        .phase(
            &parsed(&indicator_line(&two_output_groups(
                "macos-display-1:desktop:4:1,2,3,4,5:1,2,3,4,5",
            ))),
            "macos-display-1",
            "desktop",
            4,
        )
        .unwrap();
    assert_eq!(grown[0].visible, vec![1, 2, 3, 4, 5]);
    assert_eq!(groups_json(&grown).get("count"), Some(&json!(2)));
    // Empty/unknown groups never prove a target.
    let empty = parsed(&indicator_line(
        "macos-display-1:unknown:0:-:-;macos-display-2:desktop:1:1:1",
    ));
    assert!(
        baseline
            .phase(&empty, "macos-display-1", "detached", 2)
            .is_err()
    );
}

#[test]
fn indicator_oracle_refuses_missing_marker_destination_and_stale_records() {
    let baseline = IndicatorBaseline::read(
        &parsed(&indicator_line(&two_output_groups(
            "macos-display-1:desktop:2:1,2,3,4:1,2,3,4",
        ))),
        "macos-display-1",
        2,
        2,
        4,
    )
    .unwrap();
    let output = "macos-display-1";
    // Missing secondary output, or a baseline whose group count does not
    // match the native displays.
    assert!(
        baseline
            .phase(
                &parsed(&indicator_line(
                    "macos-display-1:detached:2:1,2,3,4:1,2,3,4"
                )),
                output,
                "detached",
                2
            )
            .is_err()
    );
    assert!(
        IndicatorBaseline::read(
            &parsed(&indicator_line("macos-display-1:desktop:2:1,2,3,4:1,2,3,4")),
            output,
            2,
            2,
            4
        )
        .is_err()
    );
    // Wrong detached marker (a Desktop-backed current cannot satisfy the
    // entry phase).
    assert!(
        baseline
            .phase(
                &parsed(&indicator_line(&two_output_groups(
                    "macos-display-1:desktop:2:1,2,3,4:1,2,3,4"
                ))),
                output,
                "detached",
                2
            )
            .is_err()
    );
    // Lost destination row: nominal current but the owned Desktop is no
    // longer selectable.
    assert!(
        baseline
            .phase(
                &parsed(&indicator_line(&two_output_groups(
                    "macos-display-1:desktop:4:1,2,3,4:1,2,3"
                ))),
                output,
                "desktop",
                4
            )
            .is_err()
    );
    // The other display's own current and rows are pinned to baseline.
    assert!(
        baseline
            .phase(
                &parsed(&indicator_line(
                    "macos-display-1:detached:2:1,2,3,4:1,2,3,4;macos-display-2:desktop:2:1,2:1"
                )),
                output,
                "detached",
                2
            )
            .is_err()
    );
    assert!(
        baseline
            .phase(
                &parsed(&indicator_line(
                    "macos-display-1:detached:2:1,2,3,4:1,2,3,4;macos-display-2:desktop:1:1,2:1"
                )),
                output,
                "detached",
                2
            )
            .is_err()
    );
    // A later hidden completed render masks an older matching one: the
    // newest record is the only candidate.
    let masked = format!(
        "{}{INDICATOR_PREFIX}hidden reason=core-reply-pending complete=true\n",
        indicator_line(&two_output_groups(
            "macos-display-1:detached:2:1,2,3,4:1,2,3,4"
        ))
    );
    assert!(
        baseline
            .phase(&parsed(&masked), output, "detached", 2)
            .is_err()
    );
    // A newer completed nonmatching render masks an older matching one
    // just the same.
    let remasked = format!(
        "{}{}",
        indicator_line(&two_output_groups(
            "macos-display-1:detached:2:1,2,3,4:1,2,3,4"
        )),
        indicator_line(&two_output_groups(
            "macos-display-1:desktop:2:1,2,3,4:1,2,3,4"
        ))
    );
    assert!(
        baseline
            .phase(&parsed(&remasked), output, "detached", 2)
            .is_err()
    );
    // An incomplete record is not a record; a complete one this grammar
    // cannot read refuses outright, and a truncated tail never counts.
    assert!(
        indicator_record(&format!("{INDICATOR_PREFIX}rows=2 current=2 complete=true")).is_err()
    );
    assert!(
        indicator_record(
            &indicator_line("macos-display-1:detached:2:1,2,3,4:1,2,3,4")
                .replace("complete=true", "complete=false")
        )
        .unwrap()
        .is_none()
    );
    let truncated = format!(
        "{}tiler-macos dev indicator rows=2 current=2 generation=8 groups=macos-display-1:detached",
        indicator_line(&two_output_groups(
            "macos-display-1:detached:2:1,2,3,4:1,2,3,4"
        ))
    );
    assert!(
        baseline
            .phase(&parsed(&truncated), output, "detached", 2)
            .is_ok()
    );
    // Grammar fences: unknown kind/current mismatch, duplicate outputs,
    // and non-superset selectability refuse at parse.
    assert!(parse_group("macos-display-1:off:1:1:1").is_err());
    assert!(parse_group("macos-display-1:unknown:1:1:1").is_err());
    assert!(parse_group("macos-display-1:desktop:2:1,3:1").is_err());
    assert!(parse_group("macos-display-1:desktop:4:1,2,3:1,2,3").is_err());
    assert!(parse_group("macos-display-1:desktop:1:1:1,2").is_err());
    assert!(parse_ordinals("-").unwrap().is_empty());
    assert!(indicator_record(&format!("{INDICATOR_PREFIX}rows=1 current=1 generation=8 groups=a:desktop:1:1:1;a:desktop:1:1:1 complete=true")).is_err());
}

#[test]
fn entry_foreground_report_requires_exact_member_complete_inventory_and_apply() {
    let report = "tiler-diag stage=report stamp_us=1 dispatch=4 obs=9 req=4 known=1 foreground=37809_11328 inventory_complete=1 gap=0\n";
    let apply = "tiler-macos dev detached-apply stamp_us=2 obs=9 out=macos-display-1 current_known=true desktop=- detached=macos-display-1/fullscreen-351 proof_sid=351 proof_home=ws-1\n";
    let span = format!("{report}{apply}");
    let proved =
        |span: &str| entry_foreground_proved(span, 37809, 11328, "macos-display-1", 351, "ws-1");
    assert!(proved(&span));
    assert!(!entry_foreground_proved(
        &span,
        37809,
        11329,
        "macos-display-1",
        351,
        "ws-1"
    ));
    for (field, invalid) in [
        ("known=1", "known=0"),
        ("foreground=37809_11328", "foreground=-"),
        ("inventory_complete=1", "inventory_complete=0"),
        ("gap=0", "gap=1"),
        ("stage=report", "stage=close-report"),
    ] {
        assert!(!proved(&span.replace(field, invalid)));
    }
    for (field, invalid) in [
        ("obs=9", "obs=10"),
        ("fullscreen-351", "fullscreen-352"),
        ("out=macos-display-1", "out=macos-display-2"),
        ("desktop=-", "desktop=space-21"),
        ("proof_sid=351", "proof_sid=352"),
        ("proof_home=ws-1", "proof_home=ws-2"),
        ("proof_sid=351 proof_home=ws-1", "proof=-"),
    ] {
        assert!(!proved(&format!(
            "{report}{}",
            apply.replace(field, invalid)
        )));
    }
    assert!(!proved(&format!(
        "{span}{}",
        report.replace("known=1", "known=0")
    )));
    assert!(!proved(report));
    assert!(!proved(span.trim_end()));
    assert!(!proved(""));
}

#[test]
fn redundant_indicator_recheck_accepts_dedup_and_never_an_older_match() {
    let baseline = IndicatorBaseline::read(
        &parsed(&indicator_line(&two_output_groups(
            "macos-display-1:desktop:2:1,2,3,4:1,2,3,4",
        ))),
        "macos-display-1",
        2,
        2,
        4,
    )
    .unwrap();
    let entry = indicator_line(&two_output_groups(
        "macos-display-1:detached:2:1,2,3,4:1,2,3,4",
    ));
    // The redundant select can leave an unchanged frame deduplicated:
    // the newest completed record is still the Entry render.
    assert!(
        baseline
            .phase(&parsed(&entry), "macos-display-1", "detached", 2)
            .is_ok()
    );
    // A newer hidden/one-group/mismatched record supersedes that older
    // matching render and fails; it is never skipped backwards.
    let hidden =
        format!("{entry}{INDICATOR_PREFIX}hidden reason=core-reply-pending complete=true\n");
    assert!(
        baseline
            .phase(&parsed(&hidden), "macos-display-1", "detached", 2)
            .is_err()
    );
    let one_group = format!(
        "{entry}{}",
        indicator_line("macos-display-1:detached:2:1,2,3,4:1,2,3,4")
    );
    assert!(
        baseline
            .phase(&parsed(&one_group), "macos-display-1", "detached", 2)
            .is_err()
    );
    let mismatched = format!(
        "{entry}{}",
        indicator_line(&two_output_groups(
            "macos-display-1:desktop:2:1,2,3,4:1,2,3,4"
        ))
    );
    assert!(
        baseline
            .phase(&parsed(&mismatched), "macos-display-1", "detached", 2)
            .is_err()
    );
    let other_changed = format!(
        "{entry}{}",
        indicator_line(
            "macos-display-1:detached:2:1,2,3,4:1,2,3,4;macos-display-2:desktop:2:1,2:1"
        )
    );
    assert!(
        baseline
            .phase(&parsed(&other_changed), "macos-display-1", "detached", 2)
            .is_err()
    );
    // An incomplete tail is not a newer record; the Entry render stays
    // the newest completed evidence.
    let partial = format!("{entry}{INDICATOR_PREFIX}hidden reason=core-reply-pending complete=fal");
    assert!(
        baseline
            .phase(&parsed(&partial), "macos-display-1", "detached", 2)
            .is_ok()
    );
}

fn ns_display(
    cg_id: u32,
    uuid: &str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    scale: f64,
) -> crate::ffi::NsDisplay {
    use crate::ffi::DisplayRect;
    crate::ffi::NsDisplay {
        cg_id,
        uuid: Some(uuid.to_owned()),
        frame: DisplayRect { x, y, w, h },
        visible: DisplayRect { x, y, w, h },
        scale,
    }
}

fn sls_row(uuid: &str, spaces: &[u64], current: u64) -> crate::ffi::SlsDisplayRow {
    crate::ffi::SlsDisplayRow {
        identifier: Some(uuid.to_owned()),
        spaces: spaces.to_vec(),
        current: Some(current),
    }
}

fn two_display_rows() -> Vec<crate::ffi::SlsDisplayRow> {
    // Deliberately reversed relative to NSScreen order: only the UUID
    // join may pair a display with its Space row.
    vec![
        sls_row("uuid-pin", &[10, 11, 500], 500),
        sls_row("uuid-main", &[1, 2], 1),
    ]
}

fn two_screens() -> Vec<crate::ffi::NsDisplay> {
    vec![
        ns_display(1, "uuid-main", 0.0, 0.0, 1440.0, 900.0, 2.0),
        ns_display(2, "uuid-pin", 1440.0, 0.0, 1920.0, 1080.0, 1.0),
    ]
}

#[test]
fn join_requires_separate_spaces_unique_uuids_and_exact_rows() {
    let joined = join_two_displays(&two_display_rows(), &two_screens(), Some(true), 1).unwrap();
    assert_eq!(joined.non_main.cg_id, 2);
    assert_eq!(joined.non_main.row, 0);
    assert_eq!(joined.non_main.uuid, "uuid-pin");
    assert_eq!(joined.main.cg_id, 1);
    assert_eq!(joined.main.row, 1);
    assert_eq!(joined.main.uuid, "uuid-main");
    assert_eq!(joined.non_main.scale, 1.0);
    assert_eq!(
        joined.non_main.bounds,
        crate::topology::PointsRect {
            x: 1440.0,
            y: -180.0,
            w: 1920.0,
            h: 1080.0
        }
    );
    // Unified Spaces, three displays, duplicate identity, unreadable
    // UUID, missing row and an unknown main id all refuse.
    assert!(join_two_displays(&two_display_rows(), &two_screens(), Some(false), 1).is_err());
    assert!(join_two_displays(&two_display_rows(), &two_screens(), None, 1).is_err());
    let mut three = two_screens();
    three.push(ns_display(
        3,
        "uuid-third",
        0.0,
        -1080.0,
        1280.0,
        720.0,
        1.0,
    ));
    assert!(join_two_displays(&two_display_rows(), &three, Some(true), 1).is_err());
    let mut duplicate = two_screens();
    duplicate[1].uuid = Some("uuid-main".to_owned());
    assert!(join_two_displays(&two_display_rows(), &duplicate, Some(true), 1).is_err());
    let mut no_uuid = two_screens();
    no_uuid[1].uuid = None;
    assert!(join_two_displays(&two_display_rows(), &no_uuid, Some(true), 1).is_err());
    assert!(join_two_displays(&two_display_rows()[..1], &two_screens(), Some(true), 1).is_err());
    assert!(join_two_displays(&two_display_rows(), &two_screens(), Some(true), 9).is_err());
    // Two rows with the same display identifier refuse ambiguity.
    let mut repeated = two_display_rows();
    repeated[1].identifier = Some("uuid-pin".to_owned());
    assert!(join_two_displays(&repeated, &two_screens(), Some(true), 1).is_err());
}

#[test]
fn join_and_split_orient_the_pinned_display_by_role() {
    // The same role-agnostic exact join serves both roles; `split` selects
    // the pinned side without choosing positionally.
    let joined = join_two_displays(&two_display_rows(), &two_screens(), Some(true), 1).unwrap();
    let (main_pinned, main_other) = joined.split(DetachedDisplayRole::Main);
    assert_eq!(main_pinned.cg_id, 1);
    assert_eq!(main_pinned.uuid, "uuid-main");
    assert_eq!(main_other.cg_id, 2);
    assert_eq!(main_other.uuid, "uuid-pin");
    let (non_main_pinned, non_main_other) = joined.split(DetachedDisplayRole::NonMain);
    assert_eq!(non_main_pinned.cg_id, 2);
    assert_eq!(non_main_other.cg_id, 1);
    assert_eq!(main_pinned, non_main_other);
    assert_eq!(main_other, non_main_pinned);
    assert_eq!(&joined.main, non_main_other);
    assert_eq!(&joined.non_main, non_main_pinned);
}

#[test]
fn owned_plan_is_the_exact_role_partition() {
    // The main role needs home+away on the pinned display and stages no
    // other-display Desktops; the non-main role adds its pinned trailing
    // target and the sibling's source/target pair.
    assert_eq!(
        owned_plan(DetachedDisplayRole::Main),
        OwnedPlan {
            pinned_extra: 2,
            other_source: false
        }
    );
    assert_eq!(
        owned_plan(DetachedDisplayRole::NonMain),
        OwnedPlan {
            pinned_extra: 3,
            other_source: true
        }
    );
    // Trailing reuse targets partition exactly across the two roles: the
    // main case repeats none and the non-main case proves both.
    assert!(trailing_targets(DetachedDisplayRole::Main).is_empty());
    assert_eq!(
        trailing_targets(DetachedDisplayRole::NonMain),
        [TrailingTarget::Main, TrailingTarget::Pinned].as_slice()
    );
}

#[test]
fn placement_fits_under_both_joined_scales() {
    // Left-of-main arrangement (CG x -1920..0) fits the 400x300 window
    // plus the E1 160-point slack under both the 2x and 1x readings.
    let bounds = crate::topology::PointsRect {
        x: -1920.0,
        y: -180.0,
        w: 1920.0,
        h: 1080.0,
    };
    assert_eq!(
        place_position(&bounds, (2.0, 1.0), (400.0, 300.0)),
        Some([-1160, 210])
    );
    // Mirrored scale order changes nothing.
    assert_eq!(
        place_position(&bounds, (1.0, 2.0), (400.0, 300.0)),
        Some([-1160, 210])
    );
    // A right-of-main display whose scaled widths differ too much has
    // no origin that keeps the window plus slack inside both readings.
    let right = crate::topology::PointsRect {
        x: 1440.0,
        y: -180.0,
        w: 1920.0,
        h: 1080.0,
    };
    assert_eq!(place_position(&right, (2.0, 1.0), (400.0, 300.0)), None);
    let narrow = crate::topology::PointsRect {
        x: 0.0,
        y: 0.0,
        w: 500.0,
        h: 900.0,
    };
    assert_eq!(place_position(&narrow, (2.0, 1.0), (400.0, 300.0)), None);
    let degenerate = crate::topology::PointsRect {
        x: 0.0,
        y: 0.0,
        w: f64::NAN,
        h: 900.0,
    };
    assert_eq!(
        place_position(&degenerate, (1.0, 1.0), (400.0, 300.0)),
        None
    );
}

fn trailing_spec(
    target_row: usize,
    other_row: usize,
    source: u64,
    target: u64,
    other_current: u64,
    surface: u64,
    surface_row: usize,
) -> TrailingSpec {
    TrailingSpec {
        name: "trailing-test",
        target_row,
        target_identifier: format!("display-{target_row}"),
        source,
        target,
        other_row,
        other_identifier: format!("display-{other_row}"),
        other_current,
        surface,
        surface_row,
        output: "macos-display-1".into(),
        caller: "w2",
        wid: 7,
    }
}

#[test]
fn trailing_oracle_accepts_only_the_exact_last_ordinary_arrival() {
    let pre = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 500], 500)]);
    let main = trailing_spec(0, 1, 400, 401, 500, 500, 1);
    assert_eq!(trailing_precondition(&pre, &main), Ok(()));
    let pending = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 500], 500)]);
    assert_eq!(
        trailing_arrival(&pre, &pending, &main),
        Ok(TrailingArrival::Pending)
    );
    let arrived = snapshot(&[(&[1, 400, 401], 401), (&[10, 11, 12, 500], 500)]);
    assert_eq!(
        trailing_arrival(&pre, &arrived, &main),
        Ok(TrailingArrival::Arrived)
    );
    // A creation/removal changes an ordered row and fails hard.
    let created = snapshot(&[(&[1, 400, 401, 402], 400), (&[10, 11, 12, 500], 500)]);
    assert!(trailing_arrival(&pre, &created, &main).is_err());
    // Foreign current drift fails; the target display must end exactly
    // on the source or the target.
    let foreign = snapshot(&[(&[1, 400, 401], 401), (&[10, 11, 12, 500], 11)]);
    assert!(trailing_arrival(&pre, &foreign, &main).is_err());
    let third = snapshot(&[(&[1, 400, 401], 402), (&[10, 11, 12, 500], 500)]);
    assert!(trailing_arrival(&pre, &third, &main).is_err());
    let identity = TopologySnapshot {
        displays: vec![
            DisplaySpaces {
                identifier: Some("other".into()),
                spaces: vec![1, 400, 401],
                current: Some(401),
            },
            DisplaySpaces {
                identifier: Some("display-1".into()),
                spaces: vec![10, 11, 12, 500],
                current: Some(500),
            },
        ],
    };
    assert!(trailing_arrival(&pre, &identity, &main).is_err());
    // Precondition refusals: wrong current, target not last ordinary,
    // target also on the other display, duplicated surface.
    let wrong_current = snapshot(&[(&[1, 400, 401], 401), (&[10, 11, 12, 500], 500)]);
    assert!(trailing_precondition(&wrong_current, &main).is_err());
    let target_not_last = snapshot(&[(&[1, 400, 401, 402], 400), (&[10, 11, 12, 500], 500)]);
    assert!(trailing_precondition(&target_not_last, &main).is_err());
    let shared_target = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 401, 500], 500)]);
    assert!(trailing_precondition(&shared_target, &main).is_err());
    let doubled_surface = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 500, 500], 500)]);
    assert!(trailing_precondition(&doubled_surface, &main).is_err());
    let missing_surface = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12], 500)]);
    assert!(trailing_precondition(&missing_surface, &main).is_err());
    // Pinned leg: the target row is also the surface row, so the
    // surface is excluded from the ordinary order.
    let pin_pre = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 13, 500], 11)]);
    let pin = trailing_spec(1, 0, 11, 13, 400, 500, 1);
    assert_eq!(trailing_precondition(&pin_pre, &pin), Ok(()));
    let pin_arrived = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 13, 500], 13)]);
    assert_eq!(
        trailing_arrival(&pin_pre, &pin_arrived, &pin),
        Ok(TrailingArrival::Arrived)
    );
    let pin_created = snapshot(&[(&[1, 400, 401], 400), (&[10, 11, 12, 13, 14, 500], 11)]);
    assert!(trailing_arrival(&pin_pre, &pin_created, &pin).is_err());
}

#[test]
fn trailing_submit_contract_is_one_pinned_select_zero_and_no_creation() {
    let output = "macos-display-1";
    let valid = format!(
        "{ACTION_PREFIX}workspace-select-0 submitted route=dock-swipe-pinned output={output} complete=false\n\
             {ACTION_PREFIX}op-7 observed route=dock-swipe complete=true observed_ms=297\n{}",
        applied("op-7")
    );
    assert_eq!(classify_trailing(&valid, output), Ok(1));
    assert!(classify_trailing(&valid.replace(output, "macos-display-2"), output).is_err());
    assert!(
        classify_trailing(
            &valid.replace("route=dock-swipe-pinned", "route=dock-swipe"),
            output
        )
        .is_err()
    );
    assert!(classify_trailing(&valid.replace("changed=true", "changed=false"), output).is_err());
    assert!(classify_trailing(&valid.replace("observed_ms=297", "observed_ms=x"), output).is_err());
    assert!(classify_trailing(&valid.replace("complete=true", "complete=false"), output).is_err());
    let second_observed =
        format!("{ACTION_PREFIX}op-8 observed route=dock-swipe complete=true observed_ms=1\n");
    assert!(classify_trailing(&format!("{valid}\n{second_observed}"), output).is_err());
    let dispatch_line = format!("{DISPATCH_PREFIX}op=op-9 tail\n");
    assert!(classify_trailing(&format!("{valid}\n{dispatch_line}"), output).is_err());
    let probe = "tiler-macos select route=native phase=trailing-probe sid=401 verdict=empty checked=0 shell_skipped=0 self_pid=1\n";
    assert!(classify_trailing(&format!("{valid}\n{probe}"), output).is_err());
    let refusal =
        format!("{ACTION_PREFIX}op-7 refused reason=select-0-needs-two-displays complete=false\n");
    assert!(classify_trailing(&refusal, output).is_err());
    let wrong_route = format!(
        "{ACTION_PREFIX}workspace-select-0 submitted route=dock-swipe-pinned output={output} complete=false\n"
    );
    assert!(
        classify_trailing(
            &wrong_route.replace("route=dock-swipe-pinned", "route=dock-swipe"),
            output
        )
        .is_err()
    );
    let op_zero = format!(
        "{ACTION_PREFIX}op-0 submitted route=dock-swipe-pinned output={output} complete=false\n"
    );
    assert!(classify_trailing(&op_zero, output).is_err());
}

#[test]
fn trailing_submit_contract_rejects_second_submit_and_mismatched_terminal() {
    let output = "macos-display-1";
    let submit = format!(
        "{ACTION_PREFIX}workspace-select-0 submitted route=dock-swipe-pinned output={output} complete=false\n"
    );
    let observed =
        format!("{ACTION_PREFIX}op-7 observed route=dock-swipe complete=true observed_ms=297\n");
    let terminal = format!("{}\n", applied("op-7"));
    assert!(classify_trailing(&format!("{submit}{submit}{observed}{terminal}"), output).is_err());
    let mismatched = format!("{}\n", applied("op-8"));
    assert!(classify_trailing(&format!("{submit}{observed}{mismatched}"), output).is_err());
    // A bare op terminal without the observed record is not acceptance.
    assert!(classify_trailing(&format!("{submit}{terminal}"), output).is_err());
}

fn pinned_with(
    current: Option<u64>,
    pin_target: Option<u64>,
    w0: (u32, u64),
    w1: (u32, u64),
    w3: Option<(u32, u64)>,
) -> Result<PinnedRecovery, String> {
    pinned_recovery(current, 500, 400, 401, pin_target, w0, w1, w3)
}

fn sibling(current: Option<u64>, target: u64) -> Result<OtherRecovery, String> {
    other_recovery(current, target, 400, 402)
}

#[test]
fn trailing_main_failure_recovers_home_from_w3_and_the_other_current() {
    // trailing-main failed after the pinned display moved to home: w0 is
    // still the surface member, so only w3 proves home.
    assert_eq!(
        pinned_with(Some(400), Some(402), (7, 500), (8, 401), Some((9, 400))),
        Ok(PinnedRecovery::Window { wid: 9, space: 400 })
    );
    // A Retired handoff restores the staged source; both staged currents
    // are accepted.
    assert_eq!(sibling(Some(402), 400), Ok(OtherRecovery::Switch));
    assert_eq!(sibling(Some(400), 400), Ok(OtherRecovery::InPlace));
}

#[test]
fn trailing_pinned_failure_recovers_the_empty_target_without_a_member() {
    // trailing-pinned arrived on pin_target and its restore had not run:
    // the empty target has no window predicate.
    assert_eq!(
        pinned_with(Some(402), Some(402), (7, 500), (8, 401), Some((9, 400))),
        Ok(PinnedRecovery::Empty)
    );
    assert_eq!(PinnedRecovery::Empty.member(), None);
    // Before the post, the pinned leg still fails from home using w3.
    assert_eq!(
        pinned_with(Some(400), Some(402), (7, 500), (8, 401), Some((9, 400))),
        Ok(PinnedRecovery::Window { wid: 9, space: 400 })
    );
    // Legacy arms keep w0 as the home member when no w3 exists.
    assert_eq!(
        pinned_with(Some(400), None, (7, 400), (8, 401), None),
        Ok(PinnedRecovery::Window { wid: 7, space: 400 })
    );
}

#[test]
fn fallback_restores_the_original_sibling_current_not_the_staged_one() {
    // The original pre-leg current differs from both staged currents.
    let original = 11;
    // Fallback accepts already-baseline, staged source, and staged target;
    // all three detours converge on the original current.
    assert_eq!(
        sibling(Some(original), original),
        Ok(OtherRecovery::InPlace)
    );
    for detour in [400, 402] {
        assert_eq!(sibling(Some(detour), original), Ok(OtherRecovery::Switch));
    }
    // Retired keeps the staged source as its restore target instead.
    assert_eq!(sibling(Some(402), 400), Ok(OtherRecovery::Switch));
    assert!(sibling(Some(original), 400).is_err());
    assert!(sibling(Some(999), original).is_err());
    assert!(sibling(None, original).is_err());
}

#[test]
fn fallback_proves_every_original_current() {
    let baseline = [(0, 10), (1, 11)];
    assert!(baseline_currents_hold(&baseline, &snapshot(&[(&[1], 10), (&[2], 11)])).is_ok());
    assert!(baseline_currents_hold(&baseline, &snapshot(&[(&[1], 10), (&[2, 3], 3)])).is_err());
    assert!(baseline_currents_hold(&baseline, &snapshot(&[(&[1], 10)])).is_err());
}

#[test]
fn recovery_refuses_unknown_pinned_currents_and_members() {
    assert!(pinned_with(Some(999), Some(402), (7, 500), (8, 401), Some((9, 400))).is_err());
    assert!(pinned_with(None, Some(402), (7, 500), (8, 401), Some((9, 400))).is_err());
    assert!(pinned_with(Some(400), None, (7, 500), (8, 401), None).is_err());
    assert!(pinned_with(Some(400), Some(402), (7, 500), (8, 401), Some((9, 401))).is_err());
    assert!(pinned_with(Some(500), Some(402), (7, 400), (8, 401), Some((9, 400))).is_err());
    assert!(pinned_with(Some(401), Some(402), (7, 500), (8, 400), Some((9, 400))).is_err());
    assert!(pinned_with(Some(402), None, (7, 400), (8, 401), None).is_err());
}
