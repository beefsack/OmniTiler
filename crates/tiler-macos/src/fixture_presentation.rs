#![forbid(unsafe_code)]

//! Burst-only shell-presentation checkpoint.
//!
//! The owned-Desktop proof establishes the logical current Space, window
//! membership and focus only; it cannot show that the shell composited the
//! desktop. This checkpoint reads the same exact wallpaper/Finder/menu-bar
//! CG evidence as the pinned Mission Control presentation trace, per joined
//! display, at the burst's post-setup and post-teardown boundaries.
//!
//! Only an onscreen exact wallpaper-agent window on the requested display
//! is affirmative shell evidence. A main-display blackout can leave only
//! Dock windows with the selected Desktop still reported current, so Finder
//! icons and the menu bar are recorded but never required. Anything absent,
//! offscreen, unreadable, or unmatched by a unique display join refuses; the
//! leg's blocking receipt is retained on that safety failure.
//!
//! Read-only: no posts, no Space changes, no settings writes.

use serde_json::{Value, json};

use crate::ffi::{CgBounds, NsDisplay, SlsDisplayRow};
use crate::mc_presentation_trace::ShellState;

/// Diagnostic stage token for every checkpoint record.
pub(crate) const STAGE: &str = "shell-presentation";

/// Which burst boundary this checkpoint proves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Checkpoint {
    /// Owned-Desktop setup is complete and the burst is about to run.
    PostSetup,
    /// Teardown restored and reaped everything; only the receipt is left.
    PostTeardown,
}

impl Checkpoint {
    pub(crate) const fn name(self) -> &'static str {
        match self {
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

impl DisplayPresentation {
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
}

/// One display identity from the exact managed-row / NSScreen UUID join.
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

/// Pure verdict: the session must be unlocked and every implicated display
/// must show the wallpaper onscreen. The first failing display names its
/// exact row/identity/state; Finder and menu bar never gate the proof.
pub(crate) fn verdict(lock: &str, displays: &[DisplayPresentation]) -> Result<(), String> {
    if lock != "unlocked" {
        return Err(format!(
            "session lock is {lock}; shell presentation unprovable"
        ));
    }
    if displays.is_empty() {
        return Err("no implicated display joined; shell presentation unprovable".to_owned());
    }
    for display in displays {
        if display.wallpaper != ShellState::Onscreen {
            return Err(format!(
                "display row {} (cg {}, uuid {}) wallpaper is {}; only an onscreen wallpaper proves the shell desktop",
                display.row,
                display.cg_id,
                display.uuid,
                display.wallpaper.token()
            ));
        }
    }
    Ok(())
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

/// Read-only checkpoint over the whole session: join every managed display
/// row to its screen, then classify the exact shell roles against one CG
/// inventory. Success carries per-display evidence; refusal carries the same
/// evidence plus the exact failing identity and is already a leg error body.
#[cfg(target_os = "macos")]
pub(crate) fn check(checkpoint: Checkpoint) -> Result<Value, (i32, String)> {
    use crate::ffi;
    let lock = match ffi::session_state().lock {
        ffi::SessionLock::Unlocked => "unlocked",
        ffi::SessionLock::Locked => "locked",
        ffi::SessionLock::Unknown => "unreadable",
    };
    let mut body = json!({
        "stage": STAGE,
        "checkpoint": checkpoint.name(),
        "session_lock": lock,
        "required_role": "wallpaper",
        "row_count": 0,
        "screen_count": 0,
        "displays": [],
    });
    let refuse = |mut body: Value, error: String| {
        body["outcome"] = json!("refused");
        body["error"] = json!(error);
        Err((1, body.to_string()))
    };
    let rows = match ffi::sls_display_rows() {
        Ok(rows) => rows,
        Err(error) => {
            return refuse(body, format!("managed display rows unreadable ({error})"));
        }
    };
    let screens = match ffi::ns_display_snapshot() {
        Ok(screens) => screens,
        Err(error) => return refuse(body, format!("display screens unreadable ({error})")),
    };
    body["row_count"] = rows.len().into();
    body["screen_count"] = screens.len().into();
    let targets = match join_targets(&rows, &screens) {
        Ok(targets) => targets,
        Err(error) => return refuse(body, error),
    };
    let inventory = match ffi::cg_window_list_basic() {
        Ok(inventory) => inventory,
        Err(error) => {
            return refuse(body, format!("CG window inventory unreadable ({error})"));
        }
    };
    let mut displays = Vec::with_capacity(targets.len());
    for target in targets {
        let Some(bounds) = display_bounds(target.cg_id) else {
            return refuse(
                body,
                format!(
                    "display row {} (cg {}) bounds unreadable; shell presentation unprovable",
                    target.row, target.cg_id
                ),
            );
        };
        let (wallpaper, finder, menubar) =
            crate::mc_presentation_trace::shell_states_for(&inventory, bounds);
        displays.push(DisplayPresentation {
            row: target.row,
            cg_id: target.cg_id,
            uuid: target.uuid,
            wallpaper,
            finder,
            menubar,
        });
    }
    body["displays"] = Value::Array(displays.iter().map(DisplayPresentation::evidence).collect());
    match verdict(lock, &displays) {
        Ok(()) => {
            body["outcome"] = json!("proven");
            Ok(body)
        }
        Err(error) => refuse(body, error),
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn check(checkpoint: Checkpoint) -> Result<Value, (i32, String)> {
    Err((
        1,
        json!({
            "stage": STAGE,
            "checkpoint": checkpoint.name(),
            "outcome": "refused",
            "error": "shell presentation needs macOS",
        })
        .to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::{CgWindowBasic, DisplayRect};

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

    fn display(wallpaper: ShellState) -> DisplayPresentation {
        DisplayPresentation {
            row: 0,
            cg_id: 1,
            uuid: "uuid-1".to_owned(),
            wallpaper,
            finder: ShellState::Absent,
            menubar: ShellState::Absent,
        }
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
        // Missing screen: the row's UUID has no NSScreen.
        assert!(
            join_targets(&[row(Some("uuid-1"))], &[screen(1, Some("uuid-2"))])
                .unwrap_err()
                .contains("has no screen")
        );
        // Duplicate screen UUID for one row is ambiguous.
        assert!(
            join_targets(
                &[row(Some("uuid-1")), row(Some("uuid-2"))],
                &[screen(1, Some("uuid-1")), screen(2, Some("uuid-1"))],
            )
            .unwrap_err()
            .contains("matches several screens")
        );
        // Two rows claiming one screen (duplicate row identifier) refuse.
        assert!(
            join_targets(
                &[row(Some("uuid-1")), row(Some("uuid-1"))],
                &[screen(1, Some("uuid-1")), screen(2, Some("uuid-2"))],
            )
            .unwrap_err()
            .contains("reuses screen")
        );
        // A row without an identifier cannot be homed.
        assert!(
            join_targets(&[row(None)], &[screen(1, Some("uuid-1"))])
                .unwrap_err()
                .contains("has no identifier")
        );
        // A screen without a UUID can never satisfy the bijection.
        assert!(
            join_targets(&[row(Some("uuid-1"))], &[screen(1, None)])
                .unwrap_err()
                .contains("has no screen")
        );
        // Display count changes refuse before any positional guess.
        assert!(
            join_targets(&[row(Some("uuid-1"))], &[])
                .unwrap_err()
                .contains("0 screens")
        );
    }

    #[test]
    fn wallpaper_onscreen_is_the_only_affirmative_state() {
        for (state, expected) in [
            (ShellState::Onscreen, true),
            (ShellState::Offscreen, false),
            (ShellState::Absent, false),
            (ShellState::Unreadable, false),
        ] {
            let result = verdict("unlocked", &[display(state)]);
            assert_eq!(result.is_ok(), expected, "{state:?}: {result:?}");
        }
        // Finder icons and the menu bar are evidence, never a requirement.
        assert!(verdict("unlocked", &[display(ShellState::Onscreen)]).is_ok());
        // Any implicated display that fails refuses the whole checkpoint.
        let mut failing = display(ShellState::Onscreen);
        failing.row = 1;
        failing.cg_id = 2;
        failing.uuid = "uuid-2".to_owned();
        failing.wallpaper = ShellState::Absent;
        let error = verdict("unlocked", &[display(ShellState::Onscreen), failing]).unwrap_err();
        assert!(error.contains("display row 1"), "{error}");
        assert!(error.contains("cg 2"), "{error}");
        assert!(error.contains("wallpaper is absent"), "{error}");
        // Empty evidence is unprovable, never vacuously true.
        assert!(verdict("unlocked", &[]).is_err());
    }

    #[test]
    fn lock_state_gates_the_final_checkpoint_too() {
        assert!(verdict("unlocked", &[display(ShellState::Onscreen)]).is_ok());
        for lock in ["locked", "unreadable"] {
            let error = verdict(lock, &[display(ShellState::Onscreen)]).unwrap_err();
            assert!(error.contains(lock), "{error}");
        }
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
            DisplayPresentation {
                row: 0,
                cg_id: 1,
                uuid: "uuid-1".to_owned(),
                wallpaper,
                finder,
                menubar,
            }
        };
        let wallpaper_facts = facts(
            10,
            Some(crate::mc_presentation_trace::WALLPAPER_AGENT_BUNDLE),
            None,
        );
        // Onscreen exact wallpaper agent: affirmed; no Finder/menu-bar window.
        let proven = states(&[window(10, true)], &wallpaper_facts);
        assert_eq!(proven.finder, ShellState::Absent);
        assert_eq!(proven.menubar, ShellState::Absent);
        assert!(verdict("unlocked", &[proven]).is_ok());
        // Offscreen is not affirmative.
        let offscreen = states(&[window(10, false)], &wallpaper_facts);
        assert_eq!(offscreen.wallpaper, ShellState::Offscreen);
        assert!(verdict("unlocked", &[offscreen]).is_err());
        // A readable non-wallpaper owner leaves the role absent.
        let absent = states(
            &[window(11, true)],
            &facts(11, Some("com.example.other"), None),
        );
        assert_eq!(absent.wallpaper, ShellState::Absent);
        assert!(verdict("unlocked", &[absent]).is_err());
        // An unreadable owner on the display cannot prove the role absence.
        let unreadable = states(&[window(12, true)], &facts(12, None, None));
        assert_eq!(unreadable.wallpaper, ShellState::Unreadable);
        assert!(verdict("unlocked", &[unreadable]).is_err());
        // A wallpaper window on another display never contaminates this one.
        let mut other = window(10, true);
        other.bounds = CgBounds {
            x: 200.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        let other_display = states(&[other], &wallpaper_facts);
        assert_eq!(other_display.wallpaper, ShellState::Absent);
        assert!(verdict("unlocked", &[other_display]).is_err());
    }
}
