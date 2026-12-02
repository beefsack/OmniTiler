#![forbid(unsafe_code)]

//! Burst-only shell-presentation checkpoint.
//!
//! The owned-Desktop proof covers logical current/membership/focus only. This
//! reads the pinned trace's exact wallpaper/Finder/menu-bar CG evidence per
//! exactly joined display at post-setup and post-teardown. Prove only when
//! Mission Control is verified closed and every display shows an onscreen
//! desktop surface (wallpaper OR Finder desktop) plus the menu bar wherever
//! the pre-setup baseline had it; teardown also restores every
//! baseline-onscreen surface. Wallpaper alone is not affirmative because a
//! fresh owned Space can present Finder first; a Dock-only blackout refuses.
//! Unreadable or unmatched evidence refuses but keeps its readable readings.
//! Read-only.

use serde_json::{Value, json};

#[cfg(target_os = "macos")]
use crate::ffi::CgBounds;
#[cfg(any(target_os = "macos", test))]
use crate::ffi::{NsDisplay, SlsDisplayRow};
use crate::mc_presentation_trace::ShellState;

/// Diagnostic stage token for every checkpoint record.
pub(crate) const STAGE: &str = "shell-presentation";

/// Which burst boundary this checkpoint proves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Checkpoint {
    #[cfg(any(target_os = "macos", test))]
    PostSetup,
    PostTeardown,
}

impl Checkpoint {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            #[cfg(any(target_os = "macos", test))]
            Self::PostSetup => "post-setup",
            Self::PostTeardown => "post-teardown",
        }
    }
}

/// One display's exact joined identity plus the reused shell-role states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DisplayPresentation {
    pub(crate) row: usize,
    pub(crate) cg_id: u32,
    pub(crate) uuid: String,
    pub(crate) wallpaper: ShellState,
    pub(crate) finder: ShellState,
    pub(crate) menubar: ShellState,
}

#[cfg(any(target_os = "macos", test))]
impl DisplayPresentation {
    #[cfg(target_os = "macos")]
    fn evidence(&self) -> Value {
        json!({
            "row": self.row,
            "cg_id": self.cg_id,
            "uuid": self.uuid,
            "wallpaper": self.wallpaper.token(),
            "finder": self.finder.token(),
            "menubar": self.menubar.token(),
        })
    }

    fn roles(&self) -> [(&'static str, ShellState); 3] {
        [
            ("wallpaper", self.wallpaper),
            ("Finder desktop", self.finder),
            ("menu bar", self.menubar),
        ]
    }
}

/// One display identity from the exact managed-row / NSScreen UUID join.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DisplayTarget {
    pub(crate) row: usize,
    pub(crate) cg_id: u32,
    pub(crate) uuid: String,
}

/// Exact display bijection: every managed Space row has one screen carrying
/// the same public display UUID, and no screen is claimed twice. Missing,
/// duplicated, or unidentifiable ends refuse, so a mismatched join never
/// authorizes a presentation proof.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn join_targets(
    rows: &[SlsDisplayRow],
    screens: &[NsDisplay],
) -> Result<Vec<DisplayTarget>, String> {
    if rows.len() != screens.len() {
        return Err(format!(
            "display join mismatch: {} managed rows but {} screens",
            rows.len(),
            screens.len()
        ));
    }
    let mut targets = Vec::with_capacity(rows.len());
    let mut used: Vec<u32> = Vec::with_capacity(screens.len());
    for (row_index, row) in rows.iter().enumerate() {
        let Some(uuid) = row.identifier.as_deref().filter(|uuid| !uuid.is_empty()) else {
            return Err(format!(
                "display join mismatch: managed row {row_index} has no identifier"
            ));
        };
        let mut matches = screens
            .iter()
            .filter(|screen| screen.uuid.as_deref() == Some(uuid));
        let Some(screen) = matches.next() else {
            return Err(format!(
                "display join mismatch: managed row {row_index} UUID {uuid} has no screen"
            ));
        };
        if matches.next().is_some() {
            return Err(format!(
                "display join mismatch: managed row {row_index} UUID {uuid} matches several screens"
            ));
        }
        if used.contains(&screen.cg_id) {
            return Err(format!(
                "display join mismatch: managed row {row_index} UUID {uuid} reuses screen {}",
                screen.cg_id
            ));
        }
        used.push(screen.cg_id);
        targets.push(DisplayTarget {
            row: row_index,
            cg_id: screen.cg_id,
            uuid: uuid.to_owned(),
        });
    }
    Ok(targets)
}

/// Unreadable or locked pre-setup evidence can never satisfy the later
/// comparison, so setup must not start.
#[cfg(any(target_os = "macos", test))]
fn baseline_error(lock: &str, displays: &[DisplayPresentation]) -> Option<String> {
    if lock != "unlocked" {
        return Some(format!(
            "session lock is {lock}; pre-setup shell presentation unprovable"
        ));
    }
    if displays.is_empty() {
        return Some("no pre-setup display joined; baseline unprovable".to_owned());
    }
    displays.iter().find_map(|display| {
        display
            .roles()
            .into_iter()
            .find(|(_, state)| *state == ShellState::Unreadable)
            .map(|(role, _)| {
                format!(
                    "pre-setup baseline row {} (cg {}, uuid {}) {role} is unreadable",
                    display.row, display.cg_id, display.uuid
                )
            })
    })
}

/// Pure verdict for one checkpoint. `mission_control` is the verified-absence
/// read: `Ok(true)` closed, `Ok(false)` open, `Err` unreadable. The first
/// failure names its exact row/identity/state; row order alone is not.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn verdict(
    checkpoint: Checkpoint,
    lock: &str,
    mission_control: &Result<bool, String>,
    baseline: Option<&[DisplayPresentation]>,
    current: &[DisplayPresentation],
) -> Result<(), String> {
    if lock != "unlocked" {
        return Err(format!(
            "session lock is {lock}; shell presentation unprovable"
        ));
    }
    match mission_control {
        Ok(true) => {}
        Ok(false) => {
            return Err("Mission Control is open; its overlay covers the desktop".to_owned());
        }
        Err(error) => {
            return Err(format!(
                "Mission Control unreadable ({error}); shell presentation unprovable"
            ));
        }
    }
    let Some(baseline) = baseline else {
        return Err("pre-setup shell-presentation baseline is missing".to_owned());
    };
    if baseline.len() != current.len() {
        return Err("display join changed since the pre-setup baseline".to_owned());
    }
    for now in current {
        let mut bases = baseline.iter().filter(|base| base.uuid == now.uuid);
        let (Some(base), None) = (bases.next(), bases.next()) else {
            return Err("display join changed since the pre-setup baseline".to_owned());
        };
        if base.cg_id != now.cg_id {
            return Err(format!(
                "display join changed since the pre-setup baseline: uuid {} joined cg {} then, cg {} now",
                now.uuid, base.cg_id, now.cg_id
            ));
        }
        let at = || {
            format!(
                "display row {} (cg {}, uuid {})",
                now.row, now.cg_id, now.uuid
            )
        };
        if let Some((role, _)) = now
            .roles()
            .into_iter()
            .find(|(_, state)| *state == ShellState::Unreadable)
        {
            return Err(format!(
                "{} {role} is unreadable; shell presentation unprovable",
                at()
            ));
        }
        if now.wallpaper != ShellState::Onscreen && now.finder != ShellState::Onscreen {
            return Err(format!(
                "{} has no onscreen desktop surface (wallpaper {}, Finder {}); the Dock alone cannot prove the desktop",
                at(),
                now.wallpaper.token(),
                now.finder.token()
            ));
        }
        for ((role, was), (_, is)) in base.roles().into_iter().zip(now.roles()) {
            if was == ShellState::Onscreen
                && is != ShellState::Onscreen
                && (role == "menu bar" || checkpoint == Checkpoint::PostTeardown)
            {
                return Err(format!(
                    "{} {role} is {} but the pre-setup baseline had it onscreen{}",
                    at(),
                    is.token(),
                    if checkpoint == Checkpoint::PostTeardown {
                        "; teardown did not restore the baseline shell surface"
                    } else {
                        ""
                    }
                ));
            }
        }
    }
    Ok(())
}

/// One read of the session join plus the shell roles; `error` retains the
/// partial readings of a refused read.
#[cfg(target_os = "macos")]
struct ShellRead {
    lock: &'static str,
    row_count: usize,
    screen_count: usize,
    displays: Vec<DisplayPresentation>,
    error: Option<String>,
}

#[cfg(target_os = "macos")]
fn display_bounds(cg_id: u32) -> Option<CgBounds> {
    let bounds = objc2_core_graphics::CGDisplayBounds(cg_id);
    let rect = CgBounds {
        x: bounds.origin.x,
        y: bounds.origin.y,
        w: bounds.size.width,
        h: bounds.size.height,
    };
    (rect.w > 0.0 && rect.h > 0.0).then_some(rect)
}

#[cfg(target_os = "macos")]
fn read_shell() -> ShellRead {
    use crate::ffi;
    let lock = match ffi::session_state().lock {
        ffi::SessionLock::Unlocked => "unlocked",
        ffi::SessionLock::Locked => "locked",
        ffi::SessionLock::Unknown => "unreadable",
    };
    let mut read = ShellRead {
        lock,
        row_count: 0,
        screen_count: 0,
        displays: Vec::new(),
        error: None,
    };
    if let Err(error) = fill_shell(&mut read) {
        read.error = Some(error);
    }
    read
}

/// Fill the readable parts of `read`; a refusal leaves the counts and rows
/// already collected in place.
#[cfg(target_os = "macos")]
fn fill_shell(read: &mut ShellRead) -> Result<(), String> {
    use crate::ffi;
    let rows = ffi::sls_display_rows()
        .map_err(|error| format!("managed display rows unreadable ({error})"))?;
    read.row_count = rows.len();
    let screens = ffi::ns_display_snapshot()
        .map_err(|error| format!("display screens unreadable ({error})"))?;
    read.screen_count = screens.len();
    let targets = join_targets(&rows, &screens)?;
    let inventory = ffi::cg_window_list_basic()
        .map_err(|error| format!("CG window inventory unreadable ({error})"))?;
    for target in targets {
        let bounds = display_bounds(target.cg_id).ok_or_else(|| {
            format!(
                "display row {} (cg {}) bounds unreadable; shell presentation unprovable",
                target.row, target.cg_id
            )
        })?;
        let (wallpaper, finder, menubar) =
            crate::mc_presentation_trace::shell_states_for(&inventory, bounds);
        read.displays.push(DisplayPresentation {
            row: target.row,
            cg_id: target.cg_id,
            uuid: target.uuid,
            wallpaper,
            finder,
            menubar,
        });
    }
    Ok(())
}

/// Receipt body plus the baseline, current readings and Mission Control read.
/// Refusal keeps every readable field.
#[cfg(target_os = "macos")]
fn shell_body(
    checkpoint: &str,
    read: &ShellRead,
    baseline: Option<&[DisplayPresentation]>,
) -> Value {
    let evidence = |displays: &[DisplayPresentation]| {
        displays
            .iter()
            .map(DisplayPresentation::evidence)
            .collect::<Vec<_>>()
    };
    json!({
        "stage": STAGE,
        "checkpoint": checkpoint,
        "session_lock": read.lock,
        "row_count": read.row_count,
        "screen_count": read.screen_count,
        "baseline": baseline.map(|displays| json!({"displays": evidence(displays)})),
        "displays": evidence(&read.displays),
    })
}

#[cfg(target_os = "macos")]
fn refuse(mut body: Value, error: String) -> (i32, String) {
    body["outcome"] = json!("refused");
    body["error"] = json!(error);
    (1, body.to_string())
}

/// Capture the pre-setup baseline before any burst effect. Refusal is a
/// receipt body retaining the readable readings.
#[cfg(target_os = "macos")]
pub(crate) fn baseline() -> Result<Vec<DisplayPresentation>, (i32, String)> {
    let mut read = read_shell();
    let error = read
        .error
        .take()
        .or_else(|| baseline_error(read.lock, &read.displays));
    match error {
        Some(error) => Err(refuse(shell_body("pre-setup", &read, None), error)),
        None => Ok(read.displays),
    }
}

/// Read-only checkpoint against the pre-setup baseline.
#[cfg(target_os = "macos")]
pub(crate) fn check(
    checkpoint: Checkpoint,
    baseline: Option<&[DisplayPresentation]>,
) -> Result<Value, (i32, String)> {
    let mut read = read_shell();
    let mission_control =
        crate::mc_lifecycle::live::mc_closed_verified().map_err(|error| error.to_string());
    let mut body = shell_body(checkpoint.name(), &read, baseline);
    body["mission_control"] = json!(match &mission_control {
        Ok(true) => "closed",
        Ok(false) => "open",
        Err(_) => "unreadable",
    });
    if let Err(error) = &mission_control {
        body["mission_control_error"] = json!(error);
    }
    if let Some(error) = read.error.take() {
        return Err(refuse(body, error));
    }
    match verdict(
        checkpoint,
        read.lock,
        &mission_control,
        baseline,
        &read.displays,
    ) {
        Ok(()) => {
            body["outcome"] = json!("proven");
            Ok(body)
        }
        Err(error) => Err(refuse(body, error)),
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn check(
    checkpoint: Checkpoint,
    _baseline: Option<&[DisplayPresentation]>,
) -> Result<Value, (i32, String)> {
    let body = json!({
        "stage": STAGE,
        "checkpoint": checkpoint.name(),
        "outcome": "refused",
        "error": "shell presentation needs macOS",
    });
    Err((1, body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    use crate::ffi::CgWindowBasic;
    use crate::ffi::DisplayRect;

    fn row(uuid: Option<&str>) -> SlsDisplayRow {
        SlsDisplayRow {
            identifier: uuid.map(str::to_owned),
            spaces: vec![1],
            current: Some(1),
        }
    }

    fn screen(cg_id: u32, uuid: Option<&str>) -> NsDisplay {
        let frame = DisplayRect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        NsDisplay {
            cg_id,
            uuid: uuid.map(str::to_owned),
            frame,
            visible: frame,
            scale: 1.0,
        }
    }

    fn display(
        row: usize,
        cg_id: u32,
        uuid: &str,
        wallpaper: ShellState,
        finder: ShellState,
        menubar: ShellState,
    ) -> DisplayPresentation {
        DisplayPresentation {
            row,
            cg_id,
            uuid: uuid.to_owned(),
            wallpaper,
            finder,
            menubar,
        }
    }

    fn healthy(row: usize, cg_id: u32, uuid: &str) -> DisplayPresentation {
        display(
            row,
            cg_id,
            uuid,
            ShellState::Onscreen,
            ShellState::Onscreen,
            ShellState::Onscreen,
        )
    }

    fn assess(
        checkpoint: Checkpoint,
        baseline: &[DisplayPresentation],
        current: &[DisplayPresentation],
    ) -> Result<(), String> {
        verdict(checkpoint, "unlocked", &Ok(true), Some(baseline), current)
    }

    #[test]
    fn exact_join_pairs_every_row_with_its_own_screen() {
        let targets = join_targets(
            &[row(Some("uuid-1")), row(Some("uuid-2"))],
            &[screen(1, Some("uuid-1")), screen(2, Some("uuid-2"))],
        )
        .expect("exact join");
        assert_eq!(
            targets,
            vec![
                DisplayTarget {
                    row: 0,
                    cg_id: 1,
                    uuid: "uuid-1".to_owned(),
                },
                DisplayTarget {
                    row: 1,
                    cg_id: 2,
                    uuid: "uuid-2".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn mismatched_joins_refuse_instead_of_guessing() {
        assert!(
            join_targets(&[row(Some("uuid-1"))], &[screen(1, Some("uuid-2"))])
                .unwrap_err()
                .contains("has no screen")
        );
        assert!(
            join_targets(
                &[row(Some("uuid-1")), row(Some("uuid-2"))],
                &[screen(1, Some("uuid-1")), screen(2, Some("uuid-1"))],
            )
            .unwrap_err()
            .contains("matches several screens")
        );
        assert!(
            join_targets(
                &[row(Some("uuid-1")), row(Some("uuid-1"))],
                &[screen(1, Some("uuid-1")), screen(2, Some("uuid-2"))],
            )
            .unwrap_err()
            .contains("reuses screen")
        );
        assert!(
            join_targets(&[row(None)], &[screen(1, Some("uuid-1"))])
                .unwrap_err()
                .contains("has no identifier")
        );
        assert!(
            join_targets(&[row(Some("uuid-1"))], &[screen(1, None)])
                .unwrap_err()
                .contains("has no screen")
        );
        assert!(
            join_targets(&[row(Some("uuid-1"))], &[])
                .unwrap_err()
                .contains("0 screens")
        );
    }

    #[test]
    fn desktop_surface_and_menu_bar_truth_table() {
        let base = [healthy(0, 1, "uuid-1")];
        for (wallpaper, finder, menubar, setup_ok, teardown_ok) in [
            // Healthy mismatch: the owned Space presented Finder first.
            (
                ShellState::Offscreen,
                ShellState::Onscreen,
                ShellState::Onscreen,
                true,
                false,
            ),
            (
                ShellState::Onscreen,
                ShellState::Offscreen,
                ShellState::Onscreen,
                true,
                false,
            ),
            (
                ShellState::Onscreen,
                ShellState::Onscreen,
                ShellState::Onscreen,
                true,
                true,
            ),
            // Dock-only blackout: neither desktop surface is present.
            (
                ShellState::Offscreen,
                ShellState::Offscreen,
                ShellState::Onscreen,
                false,
                false,
            ),
            (
                ShellState::Absent,
                ShellState::Absent,
                ShellState::Onscreen,
                false,
                false,
            ),
            // The baseline menu bar was onscreen and must stay onscreen.
            (
                ShellState::Offscreen,
                ShellState::Onscreen,
                ShellState::Offscreen,
                false,
                false,
            ),
        ] {
            let current = [display(0, 1, "uuid-1", wallpaper, finder, menubar)];
            let setup = assess(Checkpoint::PostSetup, &base, &current);
            assert_eq!(
                setup.is_ok(),
                setup_ok,
                "{wallpaper:?}/{finder:?}/{menubar:?}: {setup:?}"
            );
            let teardown = assess(Checkpoint::PostTeardown, &base, &current);
            assert_eq!(
                teardown.is_ok(),
                teardown_ok,
                "{wallpaper:?}/{finder:?}/{menubar:?}: {teardown:?}"
            );
        }
        // A hidden baseline menu bar is not a later requirement.
        let hidden = [
            display(
                0,
                1,
                "uuid-1",
                ShellState::Onscreen,
                ShellState::Onscreen,
                ShellState::Offscreen,
            ),
            display(
                0,
                1,
                "uuid-1",
                ShellState::Offscreen,
                ShellState::Onscreen,
                ShellState::Offscreen,
            ),
        ];
        assert!(assess(Checkpoint::PostSetup, &hidden[..1], &hidden[1..]).is_ok());
    }

    #[test]
    fn mission_control_and_unreadable_evidence_refuse() {
        let base = [healthy(0, 1, "uuid-1")];
        let now = [display(
            0,
            1,
            "uuid-1",
            ShellState::Offscreen,
            ShellState::Onscreen,
            ShellState::Onscreen,
        )];
        for (mission_control, expected) in [
            (&Ok(false), "Mission Control is open"),
            (
                &Err("AX group unreadable".to_owned()),
                "AX group unreadable",
            ),
        ] {
            let refusal = verdict(
                Checkpoint::PostSetup,
                "unlocked",
                mission_control,
                Some(&base),
                &now,
            )
            .unwrap_err();
            assert!(refusal.contains(expected), "{refusal}");
        }
        // An unreadable current role refuses even when another affirms.
        for role in 0..3 {
            let mut current = now[0].clone();
            current.wallpaper = ShellState::Onscreen;
            match role {
                0 => current.wallpaper = ShellState::Unreadable,
                1 => current.finder = ShellState::Unreadable,
                _ => current.menubar = ShellState::Unreadable,
            }
            assert!(assess(Checkpoint::PostSetup, &base, &[current]).is_err());
        }
        assert!(
            verdict(Checkpoint::PostSetup, "unlocked", &Ok(true), None, &now)
                .unwrap_err()
                .contains("baseline is missing")
        );
        for lock in ["locked", "unreadable"] {
            assert!(
                verdict(Checkpoint::PostSetup, lock, &Ok(true), Some(&base), &now)
                    .unwrap_err()
                    .contains(lock)
            );
        }
        // Baseline capture refuses an unreadable role before setup starts.
        for role in 0..3 {
            let mut base = healthy(0, 1, "uuid-1");
            match role {
                0 => base.wallpaper = ShellState::Unreadable,
                1 => base.finder = ShellState::Unreadable,
                _ => base.menubar = ShellState::Unreadable,
            }
            assert!(baseline_error("unlocked", &[base]).is_some());
        }
        assert!(baseline_error("locked", &[healthy(0, 1, "uuid-1")]).is_some());
        assert!(baseline_error("unlocked", &[]).is_some());
    }

    #[test]
    fn teardown_restores_baseline_and_join_identity() {
        let base = [healthy(0, 1, "uuid-1"), healthy(1, 2, "uuid-2")];
        // Exact baseline presentation is teardown success; reordered rows
        // are the same identity join.
        assert!(
            assess(
                Checkpoint::PostTeardown,
                &base,
                &[healthy(1, 2, "uuid-2"), healthy(0, 1, "uuid-1")]
            )
            .is_ok()
        );
        for current in [
            vec![healthy(0, 1, "uuid-1")],
            vec![
                healthy(0, 1, "uuid-1"),
                healthy(1, 2, "uuid-2"),
                healthy(2, 3, "uuid-3"),
            ],
            vec![healthy(0, 1, "uuid-1"), healthy(1, 2, "uuid-9")],
        ] {
            assert!(assess(Checkpoint::PostTeardown, &base, &current).is_err());
        }
        // Every baseline-onscreen surface must return; setup still accepts
        // the Finder-only healthy mismatch.
        let single = [healthy(0, 1, "uuid-1")];
        let mismatch = [display(
            0,
            1,
            "uuid-1",
            ShellState::Offscreen,
            ShellState::Onscreen,
            ShellState::Onscreen,
        )];
        assert!(assess(Checkpoint::PostSetup, &single, &mismatch).is_ok());
        assert!(
            assess(Checkpoint::PostTeardown, &single, &mismatch)
                .unwrap_err()
                .contains("teardown did not restore")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn classification_refuses_absent_offscreen_and_unreadable_wallpaper() {
        use crate::mc_presentation_trace::{OwnerFacts, shell_states_from};

        const TARGET: CgBounds = CgBounds {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        let window = |pid: u32, onscreen: bool| CgWindowBasic {
            wid: pid,
            pid,
            layer: -1,
            onscreen,
            bounds: TARGET,
        };
        let facts = |pid: u32, bundle: Option<&str>, exe: Option<&str>| {
            let mut facts = std::collections::BTreeMap::new();
            facts.insert(
                pid,
                OwnerFacts {
                    bundle: bundle.map(str::to_owned),
                    exe: exe.map(str::to_owned),
                },
            );
            facts
        };
        let states = |windows: &[CgWindowBasic],
                      facts: &std::collections::BTreeMap<u32, OwnerFacts>| {
            let (wallpaper, finder, menubar) = shell_states_from(windows, TARGET, facts);
            display(0, 1, "uuid-1", wallpaper, finder, menubar)
        };
        let wallpaper_facts = facts(
            10,
            Some(crate::mc_presentation_trace::WALLPAPER_AGENT_BUNDLE),
            None,
        );
        let base = [display(
            0,
            1,
            "uuid-1",
            ShellState::Onscreen,
            ShellState::Absent,
            ShellState::Absent,
        )];
        // Onscreen exact wallpaper agent is affirmative without Finder/menu
        // bar windows; offscreen, absent, unreadable and other-display
        // evidence never is.
        assert!(
            assess(
                Checkpoint::PostSetup,
                &base,
                &[states(&[window(10, true)], &wallpaper_facts)]
            )
            .is_ok()
        );
        assert!(
            assess(
                Checkpoint::PostSetup,
                &base,
                &[states(&[window(10, false)], &wallpaper_facts)]
            )
            .is_err()
        );
        let absent = states(
            &[window(11, true)],
            &facts(11, Some("com.example.other"), None),
        );
        assert_eq!(absent.wallpaper, ShellState::Absent);
        assert!(assess(Checkpoint::PostSetup, &base, &[absent]).is_err());
        let unreadable = states(&[window(12, true)], &facts(12, None, None));
        assert_eq!(unreadable.wallpaper, ShellState::Unreadable);
        assert!(assess(Checkpoint::PostSetup, &base, &[unreadable]).is_err());
        let mut other = window(10, true);
        other.bounds = CgBounds {
            x: 200.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        let other_display = states(&[other], &wallpaper_facts);
        assert_eq!(other_display.wallpaper, ShellState::Absent);
        assert!(assess(Checkpoint::PostSetup, &base, &[other_display]).is_err());
    }
}
