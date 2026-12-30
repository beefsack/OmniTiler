//! Public-report dialog lifecycle: modal `win-d` owned by `win-p`, neighbour `win-n`.

use crate::connection::{HostCapabilities, RawSettingValue};
use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::world_engine::WorldEngine;
use crate::world_report::{
    NativeObservation, NativeOccupancy, NativeWorkspaceFact, PresentationRowV4, VisibilityFact,
    WindowFact, WorldCommand, WorldReplyV4,
};
use crate::world_v4_support_tests::{empty_ingress, fact, report_full, screen};

#[derive(Clone, Copy)]
struct Profile {
    name: &'static str,
    host_owned: bool,
    attached: bool,
}
const GNOME_TILER: Profile = Profile {
    name: "gnome-tiler-owned",
    host_owned: false,
    attached: true,
};
const GNOME_HOST: Profile = Profile {
    name: "gnome-host-owned",
    host_owned: true,
    attached: true,
};
const KDE: Profile = Profile {
    name: "kde-like",
    host_owned: true,
    attached: false,
};
const PROFILES: [Profile; 3] = [GNOME_TILER, GNOME_HOST, KDE];
const fn sole(x: i32) -> Rect {
    Rect {
        x,
        y: 8,
        w: 784,
        h: 544,
    }
}
const SOLE_A: Rect = sole(8);
const SOLE_B: Rect = sole(808);

fn engine(p: Profile) -> WorldEngine {
    let tiler = !p.host_owned;
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            above: true,
            window_suppression: tiler,
            state_neutral_suppression: tiler,
            level_triggered_visibility: tiler,
            host_owned: p.host_owned,
            attached_modal_dialogs: p.attached,
            ..HostCapabilities::default()
        },
        Vec::<(String, RawSettingValue)>::new(),
    )
    .expect("valid generation")
}

fn native_of(output: &str) -> NativeWorkspaceFact {
    NativeWorkspaceFact::Value(
        if output == "out-b" {
            "native-b1"
        } else {
            "native-a1"
        }
        .into(),
    )
}

fn tile(w: &str, out: &str, x: i32, ho: bool) -> WindowFact {
    let mut f = fact(w, out, x);
    f.suppression_available = Some(true);
    if ho {
        f.native_workspace = native_of(out);
    } else {
        f.visibility = VisibilityFact {
            visible: Some(true),
            suppression_owned: Some(false),
        };
    }
    f
}

fn dlg(w: &str, owner: &str, ho: bool) -> WindowFact {
    let mut f = tile(w, "out-a", 200, ho);
    f.transient = Some(true);
    f.modal = Some(true);
    f.owner = Some(WindowId(owner.into()));
    f.window_type = Some(crate::world_report::WindowType::Dialog);
    f
}

fn roster(p: Profile, nested: bool) -> Vec<WindowFact> {
    let ho = p.host_owned;
    let d1 = dlg(if nested { "win-d1" } else { "win-d" }, "win-p", ho);
    let mut v = vec![
        tile("win-p", "out-a", 0, ho),
        tile("win-n", "out-a", 100, ho),
        d1,
    ];
    if nested {
        let mut d2 = dlg("win-d2", "win-d1", ho);
        d2.rect = Some(Rect {
            x: 300,
            y: 0,
            w: 40,
            h: 90,
        });
        v.push(d2);
    }
    v
}

fn native_row(out: &str, cur: &str) -> NativeObservation {
    NativeObservation {
        output: OutputId(out.into()),
        native_order: vec![cur.into()],
        current_native: Some(cur.into()),
        occupancy: vec![NativeOccupancy {
            native: cur.into(),
            count: Some(0),
        }],
        current_known: true,
        detached_current: None,
    }
}

struct Driver {
    e: WorldEngine,
    p: Profile,
    seq: u64,
}

impl Driver {
    fn new(p: Profile) -> Self {
        Self {
            e: engine(p),
            p,
            seq: 0,
        }
    }
    fn send(
        &mut self,
        ws: Vec<WindowFact>,
        focused: &str,
        closed: &[&str],
        cmd: Option<WorldCommand>,
    ) -> WorldReplyV4 {
        self.seq += 1;
        let seq = self.seq;
        let mut r = report_full(
            seq,
            seq,
            vec![screen("out-a", 0), screen("out-b", 800)],
            ws.clone(),
            vec![],
            focused,
            cmd.as_ref().map(|_| seq),
            cmd,
        );
        r.foreground_known = true;
        r.closed = closed.iter().map(|w| WindowId((*w).into())).collect();
        if self.p.host_owned {
            r.native = vec![
                native_row("out-a", "native-a1"),
                native_row("out-b", "native-b1"),
            ];
        }
        let mut ing = empty_ingress();
        ing.foreground = focused.into();
        ing.foreground_out = ws
            .iter()
            .find(|w| w.window.0 == focused)
            .and_then(|w| w.output.clone());
        r.presentation = PresentationRowV4::Valid(ing);
        crate::world_v4_support_tests::accepted(&mut self.e, &r)
    }
}

fn row<'a>(r: &'a WorldReplyV4, w: &str) -> Option<&'a crate::world_report::WindowDesire> {
    r.windows.iter().find(|x| x.lifetime.0 == w)
}
fn frame(r: &WorldReplyV4, w: &str) -> Option<Rect> {
    row(r, w).and_then(|x| x.allocation)
}
fn focus(r: &WorldReplyV4) -> Option<&str> {
    r.focus_request
        .as_ref()
        .map(|q| q.target.window_id().expect("window target").0.as_str())
}
fn expect_focus(r: &WorldReplyV4, want: Option<&str>, ctx: &str) {
    assert_eq!(focus(r), want, "{ctx}");
}
fn expect_tile(r: &WorldReplyV4, w: &str, want: Rect, ctx: &str) {
    assert_eq!(frame(r, w), Some(want), "{ctx}: {w} tile");
}
fn assert_no_dead(r: &WorldReplyV4, dead: &[&str], ctx: &str) {
    for d in dead {
        assert!(
            row(r, d).is_none(),
            "{ctx}: dead {d} has a desire row (incl. state writes)"
        );
        assert_ne!(focus(r), Some(*d), "{ctx}: focus targets dead {d}");
        assert_ne!(
            r.warp_request.as_ref().map(|w| w.target.0.as_str()),
            Some(*d),
            "{ctx}: warp targets dead {d}"
        );
        for t in &r.transfers {
            assert_ne!(
                t.parent.as_deref(),
                Some(*d),
                "{ctx}: transfer parent is dead {d}"
            );
        }
        if let Some(a) = r
            .focus_request
            .as_ref()
            .and_then(|q| q.after_shown.as_ref())
        {
            for m in &a.members {
                assert_ne!(m.win.0, *d, "{ctx}: afterShown member dead {d}");
            }
        }
    }
}
/// GNOME tiler-owned (REQ-SPC-01): both desires must be present and
/// neither may be plan-hidden one-sidedly; absence fails, not vacuous.
fn assert_hide_guard(p: Profile, r: &WorldReplyV4, dialog: &str, ctx: &str) {
    if p.host_owned {
        return;
    }
    let (pw, dw) = (row(r, "win-p"), row(r, dialog));
    assert!(
        pw.is_some() && dw.is_some(),
        "{ctx}: hide guard vacuous, P/D desire absent"
    );
    let (pw, dw) = (pw.unwrap(), dw.unwrap());
    assert_eq!(
        pw.visibility.is_some_and(|v| !v.shown),
        dw.visibility.is_some_and(|v| !v.shown),
        "{ctx}: one-sided P/D plan hide"
    );
}

struct Scene {
    d: Driver,
    p_frame: Rect,
    n_frame: Rect,
    home: String,
}

fn boot(p: Profile, nested: bool, mru: &[&str]) -> Scene {
    let mut d = Driver::new(p);
    let ws = roster(p, nested);
    for f in mru {
        d.send(ws.clone(), f, &[], None);
    }
    let dialog = if nested { "win-d2" } else { "win-d" };
    let settled = d.send(ws, dialog, &[], None);
    let pf = frame(&settled, "win-p").expect("P baseline frame must be real");
    let nf = frame(&settled, "win-n").expect("N baseline frame must be real");
    assert!(
        pf.w > 0 && nf.w > 0 && pf != nf,
        "baseline tiles must be distinct real frames"
    );
    Scene {
        home: row(&settled, "win-p").expect("P row").workspace.clone(),
        d,
        p_frame: pf,
        n_frame: nf,
    }
}

fn without(ws: &[WindowFact], names: &[&str]) -> Vec<WindowFact> {
    ws.iter()
        .filter(|w| !names.contains(&w.window.0.as_str()))
        .cloned()
        .collect()
}
fn mutated(ws: &[WindowFact], w: &str, f: impl Fn(&mut WindowFact)) -> Vec<WindowFact> {
    let mut v = ws.to_vec();
    for x in &mut v {
        if x.window.0 == w {
            f(x);
        }
    }
    v
}

// Clear only the closed parent's identity, not the native transient/modal facts.
fn owner_cleared(mut ws: Vec<WindowFact>, w: &str) -> Vec<WindowFact> {
    ws.iter_mut()
        .find(|f| f.window.0 == w)
        .expect("surviving dialog")
        .owner = None;
    ws
}
fn minimised(w: &mut WindowFact) {
    w.minimized = Some(true);
    w.visibility = VisibilityFact {
        visible: Some(false),
        suppression_owned: Some(false),
    };
}

#[test]
fn dialog_parent_close_dialog_stays_then_dialog_closes() {
    for p in PROFILES {
        for same in [true, false] {
            let ctx = format!("case1 {} same={same}", p.name);
            let mut s = boot(p, false, &["win-n", "win-p", "win-d"]);
            let after_p = owner_cleared(without(&roster(p, false), &["win-p"]), "win-d");
            let r = s.d.send(
                after_p.clone(),
                if same { "win-d" } else { "" },
                &["win-p"],
                None,
            );
            assert_no_dead(&r, &["win-p"], &ctx);
            expect_tile(&r, "win-n", SOLE_A, &ctx);
            assert!(row(&r, "win-d").is_some(), "{ctx}: D stays open");
            // Hide guard inapplicable here: P is dead, pair not both live.
            if same {
                expect_focus(
                    &r,
                    None,
                    &format!("{ctx}: D focus preserved, no request minted"),
                );
            }
            if !same {
                let r = s.d.send(after_p.clone(), "win-d", &[], None);
                expect_focus(&r, None, &format!("{ctx}: split settle mints nothing"));
            }
            let r =
                s.d.send(without(&after_p, &["win-d"]), "", &["win-d"], None);
            assert_no_dead(&r, &["win-p", "win-d"], &ctx);
            expect_tile(&r, "win-n", SOLE_A, &ctx);
            expect_focus(
                &r,
                Some("win-n"),
                &format!("{ctx}: survivor focus after D close"),
            );
        }
    }
}

#[test]
fn dialog_parent_minimise_restore() {
    for p in PROFILES {
        for dmin in [false, true] {
            let ctx = format!("case2 {} dmin={dmin}", p.name);
            let mut s = boot(p, false, &["win-n", "win-p", "win-d"]);
            let base = roster(p, false);
            let mut facts = mutated(&base, "win-p", minimised);
            if dmin {
                facts = mutated(&facts, "win-d", minimised);
            }
            let r = s.d.send(facts, if dmin { "" } else { "win-d" }, &[], None);
            expect_tile(&r, "win-n", SOLE_A, &ctx);
            // D minimised = focused window departed: survivor `win-n` minted.
            expect_focus(
                &r,
                if dmin { Some("win-n") } else { None },
                &format!("{ctx}: minimise focus"),
            );
            assert_hide_guard(p, &r, "win-d", &ctx);
            let mut restored = mutated(&base, "win-p", |w| w.minimized = Some(false));
            if dmin {
                restored = mutated(&restored, "win-d", minimised);
            }
            let r =
                s.d.send(restored, if dmin { "" } else { "win-d" }, &[], None);
            expect_tile(&r, "win-p", s.p_frame, &ctx);
            expect_tile(&r, "win-n", s.n_frame, &ctx);
            expect_focus(
                &r,
                if dmin { Some("win-n") } else { None },
                &format!("{ctx}: restore focus"),
            );
            assert_hide_guard(p, &r, "win-d", &ctx);
        }
    }
}

// Case 3: host-observed P display move; D follows same/later/never.
#[test]
fn dialog_parent_display_move() {
    for p in PROFILES {
        for timing in ["same", "later", "never"] {
            let ctx = format!("case3 {} {timing}", p.name);
            let mut s = boot(p, false, &["win-n", "win-p", "win-d"]);
            let base = roster(p, false);
            let move_w = |w: &'static str| {
                move |f: &mut WindowFact| {
                    f.output = Some(OutputId("out-b".into()));
                    f.rect = Some(Rect {
                        x: if w == "win-p" { 800 } else { 900 },
                        y: 0,
                        w: 40,
                        h: 90,
                    });
                    if p.host_owned {
                        f.native_workspace = native_of("out-b");
                    }
                }
            };
            let mut facts = mutated(&base, "win-p", move_w("win-p"));
            if timing == "same" {
                facts = mutated(&facts, "win-d", move_w("win-d"));
            }
            let r = s.d.send(facts.clone(), "win-d", &[], None);
            expect_tile(&r, "win-n", SOLE_A, &ctx);
            expect_tile(&r, "win-p", SOLE_B, &ctx);
            expect_focus(&r, None, &format!("{ctx}: move preserves D focus"));
            assert_hide_guard(p, &r, "win-d", &ctx);
            match timing {
                "never" => {
                    let r = s.d.send(facts, "win-d", &[], None);
                    expect_tile(&r, "win-n", SOLE_A, &ctx);
                    expect_tile(&r, "win-p", SOLE_B, &ctx);
                }
                "later" => {
                    let facts = mutated(&facts, "win-d", move_w("win-d"));
                    let r = s.d.send(facts, "win-d", &[], None);
                    assert_eq!(
                        row(&r, "win-d").map(|x| x.output.0.as_str()),
                        Some("out-b"),
                        "{ctx}: D follows in the later report itself"
                    );
                    expect_tile(&r, "win-p", SOLE_B, &ctx);
                    assert_hide_guard(p, &r, "win-d", &ctx);
                }
                _ => assert_eq!(
                    row(&r, "win-d").map(|x| x.output.0.as_str()),
                    Some("out-b"),
                    "{ctx}: D follows same report"
                ),
            }
        }
    }
}

#[test]
fn dialog_close_focus_mru() {
    for p in PROFILES {
        for (label, mru, want) in [
            ("parent-mru", &["win-n", "win-p", "win-d"][..], "win-p"),
            ("parent-not-mru", &["win-p", "win-n", "win-d"][..], "win-n"),
        ] {
            let ctx = format!("case4 {} {label}", p.name);
            let mut s = boot(p, false, mru);
            let r =
                s.d.send(without(&roster(p, false), &["win-d"]), "", &["win-d"], None);
            assert_no_dead(&r, &["win-d"], &ctx);
            expect_focus(&r, Some(want), &ctx);
            expect_tile(&r, "win-n", s.n_frame, &ctx);
            if want == "win-p" {
                expect_tile(&r, "win-p", s.p_frame, &ctx);
            }
        }
    }
}

#[test]
fn dialog_nested_lifecycle() {
    for p in PROFILES {
        let mut s = boot(p, true, &["win-n", "win-p", "win-d1", "win-d2"]);
        let base = roster(p, true);
        let after_d1 = owner_cleared(without(&base, &["win-d1"]), "win-d2");
        let r = s.d.send(after_d1, "win-d2", &["win-d1"], None);
        assert_no_dead(&r, &["win-d1"], "case5a");
        expect_tile(&r, "win-p", s.p_frame, "case5a");
        expect_tile(&r, "win-n", s.n_frame, "case5a");
        expect_focus(&r, None, "case5a: D2 focus preserved");
        assert!(row(&r, "win-d2").is_some(), "case5a: D2 remains");

        let mut s = boot(p, true, &["win-n", "win-p", "win-d1", "win-d2"]);
        // Parent closed: d1's owner identity is cleared; d2's
        // owner (d1, still live) is unchanged in every later report.
        let after_p = owner_cleared(without(&base, &["win-p"]), "win-d1");
        let r = s.d.send(after_p.clone(), "win-d2", &["win-p"], None);
        assert_no_dead(&r, &["win-p"], "case5b");
        expect_tile(&r, "win-n", SOLE_A, "case5b");
        expect_focus(&r, None, "case5b: D2 focus preserved");
        assert!(
            row(&r, "win-d1").is_some() && row(&r, "win-d2").is_some(),
            "case5b: both dialogs remain"
        );
        let r =
            s.d.send(without(&after_p, &["win-d2"]), "", &["win-d2"], None);
        assert_no_dead(&r, &["win-p", "win-d2"], "case5b D2 close");
        expect_tile(&r, "win-n", SOLE_A, "case5b D2 close");
    }
}

#[test]
fn dialog_switch_away_back() {
    for p in PROFILES {
        let ctx = format!("case6 {}", p.name);
        let mut s = boot(p, false, &["win-n", "win-p", "win-d"]);
        let base = roster(p, false);
        let away =
            s.d.send(base.clone(), "win-d", &[], None)
                .workspaces
                .iter()
                .find(|w| w.output.0 == "out-a" && w.id != s.home)
                .expect("away workspace")
                .id
                .clone();
        let sel = |ws: &str| {
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".into()),
                workspace: WorkspaceId(ws.into()),
            })
        };
        let r = s.d.send(base.clone(), "", &[], sel(&away));
        let shown = r
            .outputs
            .iter()
            .find(|o| o.output.0 == "out-a")
            .and_then(|o| o.logical_view.clone());
        assert_eq!(shown.as_deref(), Some(away.as_str()), "{ctx}: away lands");
        assert_hide_guard(p, &r, "win-d", &format!("{ctx} away"));
        // Tiler-owned: the away reply must plan-hide P and D, and the
        // next report reflects that hide applied by the host.
        let mut back_facts = base.clone();
        if !p.host_owned {
            assert_eq!(shown_of(&r, "win-p"), Some(false), "{ctx}: P hidden away");
            assert_eq!(shown_of(&r, "win-d"), Some(false), "{ctx}: D hidden away");
            back_facts = hide_applied(&base, &["win-p", "win-n", "win-d"]);
            let r = s.d.send(back_facts.clone(), "", &[], None);
            assert_eq!(
                shown_of(&r, "win-p"),
                Some(false),
                "{ctx}: P stays hidden once applied"
            );
            assert_eq!(
                shown_of(&r, "win-d"),
                Some(false),
                "{ctx}: D stays hidden once applied"
            );
        }
        let r = s.d.send(back_facts, "", &[], sel(&s.home.clone()));
        let shown = r
            .outputs
            .iter()
            .find(|o| o.output.0 == "out-a")
            .and_then(|o| o.logical_view.clone());
        assert_eq!(shown.as_deref(), Some(s.home.as_str()), "{ctx}: home lands");
        expect_focus(
            &r,
            Some("win-d"),
            &format!("{ctx}: remembered dialog focus"),
        );
        assert_hide_guard(p, &r, "win-d", &format!("{ctx} back"));
        if !p.host_owned {
            assert_eq!(shown_of(&r, "win-p"), Some(true), "{ctx}: P shown back");
            assert_eq!(shown_of(&r, "win-d"), Some(true), "{ctx}: D shown back");
        }
        // Tiles on the settle report: the back reply (still carrying
        // applied-hide facts, tiler-owned) publishes shown targets
        // without allocations until the host reports the windows shown.
        let r = s.d.send(base.clone(), "win-d", &[], None);
        expect_tile(&r, "win-p", s.p_frame, &ctx);
        expect_tile(&r, "win-n", s.n_frame, &ctx);
    }
}

fn shown_of(r: &WorldReplyV4, w: &str) -> Option<bool> {
    row(r, w).and_then(|x| x.visibility.map(|v| v.shown))
}
fn away_of(r: &WorldReplyV4, out: &str, home: &str) -> String {
    r.workspaces
        .iter()
        .find(|w| w.output.0 == out && w.id != home)
        .map(|w| w.id.clone())
        .unwrap_or_default()
}
fn hide_applied(ws: &[WindowFact], names: &[&str]) -> Vec<WindowFact> {
    let mut v = ws.to_vec();
    for f in &mut v {
        if names.contains(&f.window.0.as_str()) {
            f.visibility = VisibilityFact {
                visible: Some(false),
                suppression_owned: Some(true),
            };
            f.host_hidden = Some(true);
        }
    }
    v
}
fn sel_ws(out: &str, ws: &str) -> Option<WorldCommand> {
    Some(WorldCommand::SelectWorkspace {
        output: OutputId(out.into()),
        workspace: WorkspaceId(ws.into()),
    })
}

#[test]
fn dialog_tiler_shown_root_home() {
    // 1a: P on out-b, D reported out-a.
    let mut s = boot(GNOME_TILER, false, &["win-n", "win-p", "win-d"]);
    let base = roster(GNOME_TILER, false);
    let moved = mutated(&base, "win-p", |f| {
        f.output = Some(OutputId("out-b".into()));
        f.rect = Some(Rect {
            x: 800,
            y: 0,
            w: 40,
            h: 90,
        });
    });
    let r = s.d.send(moved.clone(), "win-d", &[], None);
    // D reported on out-a but judged by its root's home: row on out-b.
    assert_eq!(
        row(&r, "win-d").map(|x| x.output.0.as_str()),
        Some("out-b"),
        "1a: D homed by root"
    );
    assert_eq!(shown_of(&r, "win-p"), Some(true), "1a moved: P shown");
    assert_eq!(
        shown_of(&r, "win-d"),
        Some(true),
        "1a moved: D shown tracks root"
    );
    let away_a = away_of(&r, "out-a", &row(&r, "win-n").unwrap().workspace.clone());
    let home_a = row(&r, "win-n").unwrap().workspace.clone();
    let r = s.d.send(moved.clone(), "", &[], sel_ws("out-a", &away_a));
    assert_eq!(
        (shown_of(&r, "win-p"), shown_of(&r, "win-d")),
        (Some(true), Some(true)),
        "1a out-a away: root home on out-b unaffected"
    );
    let r = s.d.send(moved.clone(), "", &[], sel_ws("out-a", &home_a));
    assert_eq!(
        (shown_of(&r, "win-p"), shown_of(&r, "win-d")),
        (Some(true), Some(true)),
        "1a out-a back"
    );
    let home_b = row(&r, "win-p").unwrap().workspace.clone();
    let away_b = away_of(&r, "out-b", &home_b);
    let r =
        s.d.send(moved.clone(), "", &[], sel_ws("out-b", &away_b.clone()));
    assert_eq!(
        (shown_of(&r, "win-p"), shown_of(&r, "win-d")),
        (Some(false), Some(false)),
        "1a out-b away: both hidden"
    );
    let hidden = hide_applied(&moved, &["win-p", "win-d"]);
    let r = s.d.send(hidden.clone(), "", &[], None);
    assert_eq!(
        (shown_of(&r, "win-p"), shown_of(&r, "win-d")),
        (Some(false), Some(false)),
        "1a out-b away applied"
    );
    let r = s.d.send(hidden, "", &[], sel_ws("out-b", &home_b));
    assert_eq!(
        (shown_of(&r, "win-p"), shown_of(&r, "win-d")),
        (Some(true), Some(true)),
        "1a out-b back: both shown"
    );
    let r = s.d.send(moved, "win-d", &[], None);
    assert_eq!(
        (shown_of(&r, "win-p"), shown_of(&r, "win-d")),
        (Some(true), Some(true)),
        "1a settled"
    );

    // 1b: P minimised, D open; workspace away/back on out-a.
    let mut s = boot(GNOME_TILER, false, &["win-n", "win-p", "win-d"]);
    let base = roster(GNOME_TILER, false);
    let minp = mutated(&base, "win-p", minimised);
    let r = s.d.send(minp.clone(), "win-d", &[], None);
    assert_eq!(
        (shown_of(&r, "win-p"), shown_of(&r, "win-d")),
        (Some(true), Some(true)),
        "1b minimised P at home: state-neutral shown target"
    );
    let away = away_of(&r, "out-a", &s.home.clone());
    let r =
        s.d.send(minp.clone(), "", &[], sel_ws("out-a", &away.clone()));
    assert_eq!(
        (shown_of(&r, "win-p"), shown_of(&r, "win-d")),
        (Some(false), Some(false)),
        "1b away: both hidden"
    );
    let hidden = hide_applied(&minp, &["win-p", "win-d", "win-n"]);
    let r = s.d.send(hidden.clone(), "", &[], None);
    assert_eq!(
        (
            shown_of(&r, "win-p"),
            shown_of(&r, "win-d"),
            shown_of(&r, "win-n")
        ),
        (Some(false), Some(false), Some(false)),
        "1b away applied"
    );
    let r = s.d.send(hidden, "", &[], sel_ws("out-a", &s.home.clone()));
    assert_eq!(
        (shown_of(&r, "win-p"), shown_of(&r, "win-d")),
        (Some(true), Some(true)),
        "1b back: both shown despite minimised P"
    );
    let r = s.d.send(minp, "win-d", &[], None);
    assert_eq!(
        (shown_of(&r, "win-p"), shown_of(&r, "win-d")),
        (Some(true), Some(true)),
        "1b settled"
    );
}
