#![forbid(unsafe_code)]

//! Composite Mission Control exit readback predicate (pure).
//!
//! On the macOS 27+ WindowManager trailing route, a post may be authorized
//! only when the exact owner AX namespace is freshly absent and the complete
//! global CG inventory shows no presentation window of that identity.
//! The qualification fixture evaluates the same predicate without posting.
//!
//! Every input is a freshly read observation, never a cached handle: AX
//! handles from the append are invalid after close, so absence is proven
//! by a new traversal of the authenticated namespace on each sample, and
//! a reopen (a replacement tree, possibly under a replacement PID) refuses
//! through the same fresh reads plus the process-identity re-verification
//! below: a reused PID under a new start time refuses exactly
//! like a different PID.
//! Unreadable, partial, truncated, or stale evidence always refuses;
//! error-as-empty is unrepresentable because absence variants require an
//! authenticated PID and a readable namespace/inventory.

#[cfg(any(target_os = "macos", test))]
use crate::mc_probe::check_same_shape;
use crate::mc_probe::{McSurface, TopologySnapshot};

/// Minimum OS major for this fence (the WindowManager-owned shape).
pub const COMPOSITE_MIN_MACOS_MAJOR: u32 = 27;
/// Nominal sampling cadence for the live arm (milliseconds). macOS arm
/// only: off-macOS test builds compile this module without the arm, and
/// hosted `-D warnings` builds refuse unused items.
///
/// Rationale: nominal sleep between samples in the live arm (actual
/// spacing is this sleep plus one sample's read cost). It only paces how
/// often fresh evidence is gathered; freshness of a decision is bounded
/// separately by `COMPOSITE_FRESHNESS_MS`.
#[cfg(target_os = "macos")]
pub const COMPOSITE_SAMPLE_INTERVAL_MS: u64 = 25;
/// Freshness bound: a would-be post decision may lag the sample that
/// proved absence by at most this many milliseconds (monotonic clock).
/// The live arm revalidates with a fresh sample immediately before the
/// decision, so a stale candidate can never authorize a post.
///
/// Rationale: limits how old the proving sample may be at the decision
/// (decision age, not inter-sample spacing). Past this bound the
/// candidate refuses as stale and the live arm revalidates on a fresh
/// sample immediately before deciding.
#[cfg(any(target_os = "macos", test))]
pub const COMPOSITE_FRESHNESS_MS: u64 = 25;

/// Authenticated process identity for the fenced surface: a PID plus its
/// kernel start time (`pbi_start_tvsec`/`pbi_start_tvusec` via libproc
/// `proc_pidinfo`, see `ffi::process_start_time`). The same PID under a
/// different start time is a reused PID / replacement process and
/// refuses like any foreign identity. An unreadable start time never
/// mints an identity — the native layer collapses it to
/// `Unreadable`/`Incomplete` instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: i32,
    pub start_sec: u64,
    pub start_usec: u64,
}

/// Fresh AX namespace observation for the authenticated WindowManager
/// surface, keyed to one display's `AXDisplayID`. `Absent` means a
/// readable traversal under the carried identity exposed no `mc.display`
/// at all; `Present` means a node keyed to the display exists; `Partial`
/// means nodes exist but none keyed to the display readable (another
/// display's tree, or an unreadable/missing display ID) — still open,
/// never absence; `Unreadable` collapses every identity/AX failure and
/// can never be read as empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(target_os = "macos", test))]
pub enum AxNamespace {
    Absent { identity: ProcessIdentity },
    Present { identity: ProcessIdentity },
    Partial { identity: ProcessIdentity },
    Unreadable,
}

#[cfg(any(target_os = "macos", test))]
impl AxNamespace {
    /// Stable evidence token. macOS arm only.
    #[cfg(target_os = "macos")]
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Absent { .. } => "absent",
            Self::Present { .. } => "present",
            Self::Partial { .. } => "partial",
            Self::Unreadable => "unreadable",
        }
    }
}

/// Global CG presentation observation for one authenticated identity,
/// reduced from a complete inventory (see [`presentation_for_pid`]):
/// `Absent` means the complete inventory held no `layer >= 0` window of
/// the identity's PID on any display; `Incomplete` means the inventory
/// read failed, truncated, or skipped unknown-owner rows, so absence is
/// unprovable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(target_os = "macos", test))]
pub enum CgPresentation {
    Absent {
        identity: ProcessIdentity,
    },
    Present {
        identity: ProcessIdentity,
        windows: usize,
    },
    Incomplete,
}

#[cfg(any(target_os = "macos", test))]
impl CgPresentation {
    /// Stable evidence token. macOS arm only.
    #[cfg(target_os = "macos")]
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Absent { .. } => "absent",
            Self::Present { .. } => "present",
            Self::Incomplete => "incomplete",
        }
    }
}

/// Reduce a complete global inventory of `(owner PID, layer)` rows to the
/// presentation verdict for `identity`. Display bounds are deliberately
/// not consulted: the inventory is global (all displays), so a
/// presentation window on any display refuses. A missing layer reaches
/// this reducer as the parser's conservative `0`, so unknown-layer
/// windows of the queried PID count as present. The reducer only stamps
/// the queried identity onto the verdict; the caller fences its joined
/// sample with a native continuity post-check.
#[must_use]
#[cfg(any(target_os = "macos", test))]
pub fn presentation_for_pid(
    identity: ProcessIdentity,
    windows: impl IntoIterator<Item = (u32, i32)>,
) -> CgPresentation {
    let Ok(pid) = u32::try_from(identity.pid) else {
        return CgPresentation::Incomplete;
    };
    let count = windows
        .into_iter()
        .filter(|(owner, layer)| *owner == pid && *layer >= 0)
        .count();
    if count == 0 {
        CgPresentation::Absent { identity }
    } else {
        CgPresentation::Present {
            identity,
            windows: count,
        }
    }
}

/// Provenance of the append action being fenced: the exact surface that
/// owned the open Mission Control tree during the append and the
/// authenticated process identity resolved for that surface.
/// Re-verified against every later observation; a replacement process —
/// including one reusing the PID under a new start time —
/// refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppendProvenance {
    pub surface: McSurface,
    pub identity: ProcessIdentity,
}

/// One append-keyed candidate: the literal pre-append topology, the
/// display it was appended on, the still-current source SID, the expected
/// tail SID, and the monotonic stamp of the sampling run's first sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositeCandidate {
    pub provenance: AppendProvenance,
    pub display: usize,
    pub source_sid: u64,
    pub appended_sid: u64,
    pub original: TopologySnapshot,
    pub first_sample_ms: u64,
}

/// Every refusal of the composite fence. Variants are the evidence
/// vocabulary; [`CompositeRefusal::reason`] is the stable token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(target_os = "macos", test))]
pub enum CompositeRefusal {
    OsTooOld,
    AppendNotWindowManager,
    SampleOrder,
    StaleProof,
    /// Observation identity (PID or start time) differs from the
    /// append provenance. The evidence token stays `pid-mismatch`.
    PidMismatch,
    AxPresent,
    AxPartial,
    AxUnreadable,
    CgPresent,
    CgIncomplete,
    TopologyDrift,
}

#[cfg(any(target_os = "macos", test))]
impl CompositeRefusal {
    /// Stable evidence token shared by product and qualification.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::OsTooOld => "os-too-old",
            Self::AppendNotWindowManager => "append-not-windowmanager",
            Self::SampleOrder => "sample-order",
            Self::StaleProof => "stale-proof",
            Self::PidMismatch => "pid-mismatch",
            Self::AxPresent => "ax-present",
            Self::AxPartial => "ax-partial",
            Self::AxUnreadable => "ax-unreadable",
            Self::CgPresent => "cg-present",
            Self::CgIncomplete => "cg-incomplete",
            Self::TopologyDrift => "topology-drift",
        }
    }
}

/// Literal tail-append topology check with the detail kept for evidence:
/// same display shape/identifiers, no duplicate SIDs, the target row is
/// exactly the original row plus `appended_sid` at the tail, the source
/// is still the target row's current, and every other row (spaces and
/// current) is unchanged.
#[cfg(any(target_os = "macos", test))]
pub fn check_tail_append(
    original: &TopologySnapshot,
    current: &TopologySnapshot,
    display: usize,
    source_sid: u64,
    appended_sid: u64,
) -> Result<(), String> {
    check_same_shape(original, current, "composite").map_err(|e| e.to_string())?;
    let row = original
        .displays
        .get(display)
        .ok_or_else(|| format!("composite topology: display {display} unknown; refusing"))?;
    if row.current != Some(source_sid) {
        return Err(format!(
            "composite topology: source {source_sid} was not the current Space of display {display} in the original row (current {:?}); refusing",
            row.current
        ));
    }
    if original.all_sids().contains(&appended_sid) {
        return Err(format!(
            "composite topology: appended SID {appended_sid} already existed in the original row; refusing"
        ));
    }
    let mut all = current.all_sids();
    let total = all.len();
    all.sort_unstable();
    all.dedup();
    if all.len() != total {
        return Err(
            "composite topology: duplicate Space IDs in the current topology; refusing".to_owned(),
        );
    }
    for (di, (before, after)) in original
        .displays
        .iter()
        .zip(current.displays.iter())
        .enumerate()
    {
        if di == display {
            let mut want = before.spaces.clone();
            want.push(appended_sid);
            if after.spaces != want {
                return Err(format!(
                    "composite topology: display {di} row is {:?}, want the original row plus tail {appended_sid} ({want:?}); refusing",
                    after.spaces
                ));
            }
            if after.current != Some(source_sid) {
                return Err(format!(
                    "composite topology: source {source_sid} is no longer current on display {di} (current {:?}); refusing",
                    after.current
                ));
            }
        } else if after.spaces != before.spaces || after.current != before.current {
            return Err(format!(
                "composite topology: non-target display {di} drifted (spaces or current changed); refusing"
            ));
        }
    }
    Ok(())
}

/// The composite decision over one fresh sample set. Every refusal is
/// named. `sample_ms` precedes the oldest observation and
/// `decision_ms` bounds its age at the would-be post, not just the age of
/// the last observation. Callers must read fresh state again at the post
/// boundary; this cannot detect a reopen after all observations.
#[cfg(any(target_os = "macos", test))]
pub fn composite_would_post(
    os_major: Option<u32>,
    candidate: &CompositeCandidate,
    ax: &AxNamespace,
    cg: &CgPresentation,
    topology: &TopologySnapshot,
    sample_ms: u64,
    decision_ms: u64,
) -> Result<(), CompositeRefusal> {
    if !os_major.is_some_and(|major| major >= COMPOSITE_MIN_MACOS_MAJOR) {
        return Err(CompositeRefusal::OsTooOld);
    }
    if candidate.provenance.surface != McSurface::WindowManager {
        return Err(CompositeRefusal::AppendNotWindowManager);
    }
    if sample_ms < candidate.first_sample_ms || decision_ms < sample_ms {
        return Err(CompositeRefusal::SampleOrder);
    }
    let provenance_identity = candidate.provenance.identity;
    match ax {
        AxNamespace::Unreadable => return Err(CompositeRefusal::AxUnreadable),
        AxNamespace::Present { .. } => return Err(CompositeRefusal::AxPresent),
        AxNamespace::Partial { identity } => {
            return Err(if *identity == provenance_identity {
                CompositeRefusal::AxPartial
            } else {
                CompositeRefusal::PidMismatch
            });
        }
        AxNamespace::Absent { identity } => {
            if *identity != provenance_identity {
                return Err(CompositeRefusal::PidMismatch);
            }
        }
    }
    match cg {
        CgPresentation::Incomplete => return Err(CompositeRefusal::CgIncomplete),
        CgPresentation::Present { identity, .. } => {
            return Err(if *identity == provenance_identity {
                CompositeRefusal::CgPresent
            } else {
                CompositeRefusal::PidMismatch
            });
        }
        CgPresentation::Absent { identity } => {
            if *identity != provenance_identity {
                return Err(CompositeRefusal::PidMismatch);
            }
        }
    }
    // Freshness is judged only once the sample otherwise proves absence:
    // a present/stale sample reports its presence token (the informative
    // refusal), and staleness decides exactly the would-be-accepting case.
    if decision_ms - sample_ms > COMPOSITE_FRESHNESS_MS {
        return Err(CompositeRefusal::StaleProof);
    }
    check_tail_append(
        &candidate.original,
        topology,
        candidate.display,
        candidate.source_sid,
        candidate.appended_sid,
    )
    .map_err(|_| CompositeRefusal::TopologyDrift)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mc_probe::DisplaySpaces;

    const WM_PID: i32 = 4242;
    const WM_START_SEC: u64 = 1_700_000_000;
    const WM_START_USEC: u64 = 123_456;
    const OTHER_START_SEC: u64 = WM_START_SEC + 1;

    fn proc_identity(pid: i32, start_sec: u64, start_usec: u64) -> ProcessIdentity {
        ProcessIdentity {
            pid,
            start_sec,
            start_usec,
        }
    }

    fn wm_identity() -> ProcessIdentity {
        proc_identity(WM_PID, WM_START_SEC, WM_START_USEC)
    }

    fn snap(rows: &[(&str, &[u64], Option<u64>)]) -> TopologySnapshot {
        TopologySnapshot {
            displays: rows
                .iter()
                .map(|(id, spaces, current)| DisplaySpaces {
                    identifier: Some((*id).to_owned()),
                    spaces: (*spaces).to_vec(),
                    current: *current,
                })
                .collect(),
        }
    }

    fn original() -> TopologySnapshot {
        snap(&[("D0", &[10, 11], Some(10))])
    }

    fn appended() -> TopologySnapshot {
        snap(&[("D0", &[10, 11, 99], Some(10))])
    }

    fn candidate() -> CompositeCandidate {
        CompositeCandidate {
            provenance: AppendProvenance {
                surface: McSurface::WindowManager,
                identity: wm_identity(),
            },
            display: 0,
            source_sid: 10,
            appended_sid: 99,
            original: original(),
            first_sample_ms: 1_000,
        }
    }

    fn absent() -> (AxNamespace, CgPresentation) {
        (
            AxNamespace::Absent {
                identity: wm_identity(),
            },
            CgPresentation::Absent {
                identity: wm_identity(),
            },
        )
    }

    #[test]
    fn happy_path_would_post() {
        let (ax, cg) = absent();
        assert_eq!(
            composite_would_post(Some(27), &candidate(), &ax, &cg, &appended(), 1_100, 1_100),
            Ok(())
        );
        // Exactly at the freshness bound still authorizes.
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &ax,
                &cg,
                &appended(),
                1_100,
                1_100 + COMPOSITE_FRESHNESS_MS
            ),
            Ok(())
        );
    }

    #[test]
    fn pinned_second_row_candidate_preserves_sibling_row() {
        // The pin names display 1: the tail lands only there and the
        // sibling row 0 stays byte-identical in spaces and current.
        let mut row_one = candidate();
        row_one.display = 1;
        row_one.source_sid = 20;
        row_one.original = snap(&[("D0", &[10, 11], Some(10)), ("D1", &[20, 21], Some(20))]);
        let (ax, cg) = absent();
        let appended = snap(&[("D0", &[10, 11], Some(10)), ("D1", &[20, 21, 99], Some(20))]);
        assert_eq!(
            composite_would_post(Some(27), &row_one, &ax, &cg, &appended, 1_100, 1_100),
            Ok(())
        );
        // A sibling-row drift (spaces or current) refuses as topology
        // drift, even when the pinned row itself appended exactly.
        for drifted in [
            snap(&[
                ("D0", &[10, 11, 12], Some(10)),
                ("D1", &[20, 21, 99], Some(20)),
            ]),
            snap(&[("D0", &[10, 11], Some(11)), ("D1", &[20, 21, 99], Some(20))]),
        ] {
            assert_eq!(
                composite_would_post(Some(27), &row_one, &ax, &cg, &drifted, 1_100, 1_100),
                Err(CompositeRefusal::TopologyDrift)
            );
        }
        // An append landing on the sibling row instead of the pinned row
        // refuses the same way: never re-pinned by position or outcome.
        let wrong_row = snap(&[("D0", &[10, 11, 99], Some(10)), ("D1", &[20, 21], Some(20))]);
        assert_eq!(
            composite_would_post(Some(27), &row_one, &ax, &cg, &wrong_row, 1_100, 1_100),
            Err(CompositeRefusal::TopologyDrift)
        );
    }

    #[test]
    fn os_and_surface_gates_refuse() {
        let (ax, cg) = absent();
        for os in [None, Some(26), Some(15)] {
            assert_eq!(
                composite_would_post(os, &candidate(), &ax, &cg, &appended(), 1_100, 1_100),
                Err(CompositeRefusal::OsTooOld)
            );
        }
        let mut dock = candidate();
        dock.provenance.surface = McSurface::Dock;
        assert_eq!(
            composite_would_post(Some(27), &dock, &ax, &cg, &appended(), 1_100, 1_100),
            Err(CompositeRefusal::AppendNotWindowManager)
        );
    }

    #[test]
    fn wrong_pid_refuses_on_both_sources() {
        let other = proc_identity(7777, WM_START_SEC, WM_START_USEC);
        let cg_ok = CgPresentation::Absent {
            identity: wm_identity(),
        };
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &AxNamespace::Absent { identity: other },
                &cg_ok,
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::PidMismatch)
        );
        let ax_ok = AxNamespace::Absent {
            identity: wm_identity(),
        };
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &ax_ok,
                &CgPresentation::Absent { identity: other },
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::PidMismatch)
        );
        // A replacement tree under a new PID is present, not absent.
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &AxNamespace::Present { identity: other },
                &cg_ok,
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::AxPresent)
        );
    }

    #[test]
    fn reused_pid_new_incarnation_refuses() {
        // Same PID, new start time: a reused PID must not pass
        // as continuity on either absence source.
        let reused = proc_identity(WM_PID, OTHER_START_SEC, WM_START_USEC);
        let cg_ok = CgPresentation::Absent {
            identity: wm_identity(),
        };
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &AxNamespace::Absent { identity: reused },
                &cg_ok,
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::PidMismatch)
        );
        let ax_ok = AxNamespace::Absent {
            identity: wm_identity(),
        };
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &ax_ok,
                &CgPresentation::Absent { identity: reused },
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::PidMismatch)
        );
        // Partial evidence under the reused PID is still a mismatch,
        // never the same-identity partial token.
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &AxNamespace::Partial { identity: reused },
                &cg_ok,
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::PidMismatch)
        );
        // A present replacement tree under the reused PID refuses as
        // present, matching the wrong-PID presence semantics.
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &AxNamespace::Present { identity: reused },
                &cg_ok,
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::AxPresent)
        );
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &ax_ok,
                &CgPresentation::Present {
                    identity: reused,
                    windows: 1
                },
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::PidMismatch)
        );
    }

    #[test]
    fn partial_and_unreadable_absence_refuse() {
        let cg_ok = CgPresentation::Absent {
            identity: wm_identity(),
        };
        // Partial: mc.display nodes exist but none keyed/readable for the
        // display — an error-as-empty read must never authorize.
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &AxNamespace::Partial {
                    identity: wm_identity(),
                },
                &cg_ok,
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::AxPartial)
        );
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &AxNamespace::Unreadable,
                &cg_ok,
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::AxUnreadable)
        );
        // Transient natural state: AX already absent, CG still presenting.
        let ax_ok = AxNamespace::Absent {
            identity: wm_identity(),
        };
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &ax_ok,
                &CgPresentation::Present {
                    identity: wm_identity(),
                    windows: 3
                },
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::CgPresent)
        );
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &ax_ok,
                &CgPresentation::Incomplete,
                &appended(),
                1_100,
                1_100
            ),
            Err(CompositeRefusal::CgIncomplete)
        );
    }

    #[test]
    fn cg_reducer_is_global_across_displays() {
        // Rows carry only (owner, layer): no display filter exists, so a
        // layer>=0 window of the PID anywhere in the global inventory —
        // including one that sits on another display — presents.
        let other_display_and_target = [(900, 0), (WM_PID as u32, 14), (WM_PID as u32, -1)];
        assert_eq!(
            presentation_for_pid(wm_identity(), other_display_and_target),
            CgPresentation::Present {
                identity: wm_identity(),
                windows: 1
            }
        );
        // Subnormal (wallpaper) layers alone are not presentation.
        assert_eq!(
            presentation_for_pid(wm_identity(), [(WM_PID as u32, -1), (12, 0)]),
            CgPresentation::Absent {
                identity: wm_identity()
            }
        );
        // Default-layer (0) rows of the PID count (conservative).
        assert_eq!(
            presentation_for_pid(wm_identity(), [(WM_PID as u32, 0)]),
            CgPresentation::Present {
                identity: wm_identity(),
                windows: 1
            }
        );
        // An out-of-range PID can never prove absence.
        assert_eq!(
            presentation_for_pid(proc_identity(-1, WM_START_SEC, WM_START_USEC), [(1, 0)]),
            CgPresentation::Incomplete
        );
    }

    #[test]
    fn stale_and_reopened_candidates_refuse() {
        let (ax, cg) = absent();
        // One millisecond past the freshness bound: stale.
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &ax,
                &cg,
                &appended(),
                1_100,
                1_100 + COMPOSITE_FRESHNESS_MS + 1
            ),
            Err(CompositeRefusal::StaleProof)
        );
        // Decision before the sample, or a sample from before the run.
        assert_eq!(
            composite_would_post(Some(27), &candidate(), &ax, &cg, &appended(), 1_100, 1_099),
            Err(CompositeRefusal::SampleOrder)
        );
        assert_eq!(
            composite_would_post(Some(27), &candidate(), &ax, &cg, &appended(), 999, 999),
            Err(CompositeRefusal::SampleOrder)
        );
        // Reopen before the final check: the fresh revalidation sample
        // sees the replacement tree present and refuses, even though the
        // earlier candidate sample was accepting and fresh.
        assert_eq!(
            composite_would_post(
                Some(27),
                &candidate(),
                &AxNamespace::Present {
                    identity: wm_identity(),
                },
                &cg,
                &appended(),
                1_200,
                1_200
            ),
            Err(CompositeRefusal::AxPresent)
        );
    }

    #[test]
    fn unexpected_and_drifted_rows_refuse() {
        let (ax, cg) = absent();
        // Second appended SID beyond the expected tail.
        let two_new = snap(&[("D0", &[10, 11, 99, 100], Some(10))]);
        assert_eq!(
            composite_would_post(Some(27), &candidate(), &ax, &cg, &two_new, 1_100, 1_100),
            Err(CompositeRefusal::TopologyDrift)
        );
        // Expected SID inserted mid-row instead of the tail.
        let mid = snap(&[("D0", &[10, 99, 11], Some(10))]);
        assert_eq!(
            composite_would_post(Some(27), &candidate(), &ax, &cg, &mid, 1_100, 1_100),
            Err(CompositeRefusal::TopologyDrift)
        );
        // Source no longer current.
        let switched = snap(&[("D0", &[10, 11, 99], Some(99))]);
        assert_eq!(
            composite_would_post(Some(27), &candidate(), &ax, &cg, &switched, 1_100, 1_100),
            Err(CompositeRefusal::TopologyDrift)
        );
        // No append at all (closed-baseline shape).
        assert_eq!(
            composite_would_post(Some(27), &candidate(), &ax, &cg, &original(), 1_100, 1_100),
            Err(CompositeRefusal::TopologyDrift)
        );
        // Another display row drifted while the target row is exact.
        let before = snap(&[("D0", &[10, 11], Some(10)), ("D1", &[20], Some(20))]);
        let after = snap(&[("D0", &[10, 11, 99], Some(10)), ("D1", &[20, 21], Some(20))]);
        let mut multi = candidate();
        multi.original = before;
        assert_eq!(
            composite_would_post(Some(27), &multi, &ax, &cg, &after, 1_100, 1_100),
            Err(CompositeRefusal::TopologyDrift)
        );
        // Display identity replacement refuses positionally.
        let swapped = snap(&[("DX", &[10, 11, 99], Some(10))]);
        assert_eq!(
            composite_would_post(Some(27), &candidate(), &ax, &cg, &swapped, 1_100, 1_100),
            Err(CompositeRefusal::TopologyDrift)
        );
    }

    #[test]
    fn tail_check_names_the_drift() {
        let err = check_tail_append(&original(), &original(), 0, 10, 99)
            .expect_err("missing tail refuses");
        assert!(err.contains("tail 99"), "unexpected detail: {err}");
        assert_eq!(
            check_tail_append(&original(), &appended(), 0, 10, 99),
            Ok(())
        );
    }
}
