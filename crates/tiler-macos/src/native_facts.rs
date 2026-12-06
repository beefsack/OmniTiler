#![forbid(unsafe_code)]

//! Typed native fact readers for the scoped tile (read-only, no titles).
//!
//! Threading (fixed architecture):
//! - [`read_app_window_facts`] and [`read_app_window_facts_retaining`] run
//!   on the owning per-app AX thread: every `AxElement` is constructed,
//!   used, and dropped there, except the exact handles the retaining variant
//!   returns from the same successful enumeration (owner thread only, never
//!   sent elsewhere). A finite messaging timeout is set BEFORE every join
//!   and read (app element and each window object); a refused timeout skips
//!   the narrow read, never an unbounded one.
//! - [`read_app_facts`] runs on the caller (main) thread over public AppKit
//!   (`NSRunningApplication`, no AX consent involved).
//!
//! Honesty: window reads carry unknowns as `None` (frame plus identity are
//! the only failing legs). Classification never sees a partial window:
//! [`NativeWindowFacts::to_ax_facts`] / [`to_cg_facts`] return `None` while
//! any required fact is unknown, so an incomplete read can never publish as
//! a complete replacement (which would invent destruction downstream).
//! Counts (`requested`/`observed`/`failed` plus the first cause) mirror the
//! existing snapshot contract: any failed leg fails the read, never an empty
//! list standing in for truth.
//!
//! Size hints: only actually reported minimums fill [`WindowSizeHints`]
//! (`AXMinSize`, then `AXMinimumSize` per Rectangle prior art, see
//! [`crate::ffi`]). No AX max size is probed (no surveyed source reads one),
//! so max stays absent — and nothing is ever inferred from `AXSize`
//! settability, which is carried only for the later TBD decision.

use tiler_core::size_hints::WindowSizeHints;

use crate::classifier::{ActivationPolicy, AppFacts, AxFacts, CgFacts};
use crate::ffi::{
    AxAttributePresence, AxElement, ax_attribute_presence, ax_bool_attribute, ax_fullscreen_state,
    ax_get_frame, ax_is_size_settable, ax_min_size, ax_set_messaging_timeout, ax_string_attribute,
    ax_window_id, cg_window_list_basic,
};

/// Caption controls a standard titled window exposes and a borderless
/// full-display surface does not. Probed ONLY after a window positively
/// matches the full-display candidate rule, and the probe stops at the
/// first positively read control.
pub(crate) const CAPTION_CONTROL_ATTRIBUTES: [&str; 4] = [
    "AXCloseButton",
    "AXZoomButton",
    "AXMinimizeButton",
    "AXFullScreenButton",
];

/// Typed AX/CG facts for one window. `None` is honest unknown (unreadable or
/// unsupported attribute), never a claim about the window. No titles, no
/// content, no owner names.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeWindowFacts {
    pub wid: u32,
    /// `AXRole` (e.g. `AXWindow`, `AXSheet`).
    pub role: Option<String>,
    /// `AXSubrole` (e.g. `AXStandardWindow`, `AXDialog`).
    pub subrole: Option<String>,
    /// Fullscreen state (`AXFullScreen`, rift-spelled `AXFullscreen`
    /// fallback). Required for classification. This is the RAW AX fact and
    /// stays the only authority for native Space membership, detached
    /// fullscreen surfaces, and native exit lanes.
    pub fullscreen: Option<bool>,
    /// `AXMinimized`. Required for classification.
    pub minimized: Option<bool>,
    /// `AXModal`. No surveyed prior art: `None` on any unsupported read.
    /// The classifier fallback stays an explicit caller decision, never a
    /// hidden default here.
    pub modal: Option<bool>,
    /// Whether `AXSize` is settable. Carried only, never consulted (TBD lane).
    pub size_settable: Option<bool>,
    /// Actually reported minimum size in points, where available.
    pub min_size: Option<(f64, f64)>,
    /// Always `None`: no surveyed source reads an AX max size (TBD).
    pub max_size: Option<(f64, f64)>,
    /// `AXPosition` + `AXSize` in screen points.
    pub frame: Option<crate::ffi::AxFrame>,
    /// `kCGWindowLayer` for the joined CG entry.
    pub cg_layer: Option<i32>,
    /// `kCGWindowIsOnscreen` for the joined CG entry.
    pub cg_onscreen: Option<bool>,
}

/// True only for a positively read non-standard auxiliary window: `AXRole`
/// `AXWindow` with `AXSubrole` `AXUnknown` (macOS's fullscreen presentation /
/// toolbar proxy surfaces, e.g. capture3 WID 10815). Both legs must have
/// read; a missing role or subrole stays unknown and fail-closed. This shape
/// is never a tile (legacy classifier: `UnknownRole`) and never a recognized
/// float member (dialog/sheet/floating keep their own subroles), so it is
/// not a snapshot member: it is neither published to the roster nor allowed
/// to refuse the whole snapshot for its own unread legs.
#[must_use]
pub(crate) fn is_nonstandard_auxiliary(role: Option<&str>, subrole: Option<&str>) -> bool {
    role == Some(crate::classifier::ROLE_WINDOW)
        && subrole == Some(crate::classifier::SUBROLE_UNKNOWN)
}

/// Exact full-display match: the AX outer frame rounded 1:1 to whole logical
/// points (the existing v2 cutover convention,
/// [`crate::topology::PointsRect::to_rect`]) equals one full display frame.
/// The comparison is against the FULL display rect (menu bar included), never
/// the work area, and never the CG frame (CG corroborates identity only).
#[cfg(test)]
#[must_use]
pub(crate) fn frame_matches_full_display(
    frame: &crate::ffi::AxFrame,
    full_display_frames: &[tiler_core::geometry::Rect],
) -> bool {
    frame_matches_any_full_display(frame, full_display_frames.iter().copied())
}

/// Lazy [`frame_matches_full_display`] for callers holding display domains:
/// the rounded frame is compared while iterating, never copied into a
/// temporary collection.
#[must_use]
pub(crate) fn frame_matches_any_full_display(
    frame: &crate::ffi::AxFrame,
    full_display_frames: impl IntoIterator<Item = tiler_core::geometry::Rect>,
) -> bool {
    let rounded = crate::topology::PointsRect {
        x: frame.x,
        y: frame.y,
        w: frame.w,
        h: frame.h,
    }
    .to_rect();
    rounded.is_some_and(|rect| full_display_frames.into_iter().any(|frame| frame == rect))
}

/// Positive raw/fullscreen + CG-join + geometry leg. Split from the Space
/// leg so live callers compare the frame exactly once.
pub(crate) fn borderless_identity_geometry_match(
    raw_fullscreen: Option<bool>,
    cg_joined: bool,
    frame_matched: bool,
) -> bool {
    raw_fullscreen == Some(false) && cg_joined && frame_matched
}

/// Snapshot-side home evidence for the derived borderless rule, taken from
/// the SAME single membership read published in `ScopedWindowMeta` plus the
/// retained user-domain rows from that topology revision (each domain's own
/// type read already proved the Space user, or recorded the type gap).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BorderlessHome {
    /// Exactly one Space homed by retained readable user domains and no
    /// matching unreadable-type row: an exact readable user home.
    User,
    /// Empty membership (unknown home) or a matching type-gap domain.
    /// This never claims derived protection or pays the caption probe: the
    /// raw fact stays false/unasserted, and the existing missing-membership
    /// hold plus the pre-write exact-membership fence do the protection.
    Unknown,
    /// Multi-Space, or a single Space no retained user domain homes
    /// (non-user or outside the retainable topology).
    Elsewhere,
}

/// Classify the snapshot's one membership read against retained domains.
/// Empty membership is unknown home (never an error), and a type-gap
/// domain keeps uncertainty: neither invents User authority nor a
/// positive non-user clear.
#[must_use]
pub(crate) fn borderless_home(
    spaces: &[u64],
    domains: impl IntoIterator<Item = (u64, bool)>,
) -> BorderlessHome {
    let [space] = spaces else {
        return if spaces.is_empty() {
            BorderlessHome::Unknown
        } else {
            BorderlessHome::Elsewhere
        };
    };
    let mut matched = false;
    let mut unreadable = false;
    for (domain_space, readable) in domains {
        if domain_space == *space {
            matched = true;
            unreadable |= !readable;
        }
    }
    match (matched, unreadable) {
        (false, _) => BorderlessHome::Elsewhere,
        (true, false) => BorderlessHome::User,
        (true, true) => BorderlessHome::Unknown,
    }
}

/// Derived borderless-fullscreen protection from the snapshot's single
/// membership read. The cheap local legs gate everything: raw AX fullscreen
/// explicitly false, the CG identity join, and the exact rounded full-display
/// AX frame (menu bar included, never the work area or CG geometry). Only an
/// exact readable user home pays the caption probe. An absent or
/// indeterminate caption read protects; a known present control, an
/// unknown home, or a positively elsewhere/non-user home leaves the raw
/// fact false/unasserted (existing membership holds and the pre-write
/// exact-membership fence protect without guessing authority). Never feeds
/// native Space membership or native exit authority.
pub(crate) fn borderless_fullscreen_protected(
    raw_fullscreen: Option<bool>,
    cg_joined: bool,
    frame_matched: bool,
    home: BorderlessHome,
    caption_present: impl FnOnce() -> Option<bool>,
) -> bool {
    if !borderless_identity_geometry_match(raw_fullscreen, cg_joined, frame_matched) {
        return false;
    }
    match home {
        BorderlessHome::User => caption_present() != Some(true),
        BorderlessHome::Unknown | BorderlessHome::Elsewhere => false,
    }
}

/// Live caption probe on the joined window element: stop at the first
/// positively read control; absence/indeterminacy never stops the scan (a
/// later present control still clears). Any positively read caption control
/// clears protection; all-absent/all-unknown protects. Shared by the
/// snapshot read and the pre-write fence, never collecting the results.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn live_caption_controls_present(window: &AxElement) -> bool {
    CAPTION_CONTROL_ATTRIBUTES
        .iter()
        .any(|name| ax_attribute_presence(window, name) == AxAttributePresence::Present)
}

impl NativeWindowFacts {
    /// Positively read non-standard auxiliary (see
    /// [`is_nonstandard_auxiliary`]): never a snapshot member, never an
    /// anchor subject.
    #[must_use]
    pub(crate) fn is_nonstandard_auxiliary(&self) -> bool {
        is_nonstandard_auxiliary(self.role.as_deref(), self.subrole.as_deref())
    }

    /// Classifier AX inputs. `None` while `fullscreen` or `minimized` is
    /// unknown. HONESTY (whole-snapshot rule): a `None` here must make the
    /// caller refuse the incomplete whole snapshot (see
    /// [`NativeReadOutcome::classify_all`)) — silently omitting the window
    /// and publishing the rest as a complete replacement would invent the
    /// destruction of a live window downstream. `modal_fallback` decides an
    /// unknown `modal` explicitly at the call site (pass `false` until
    /// `AXModal` live calibration lands; no surveyed source proves it).
    /// Unknown `size_settable` maps to `false` with the raw `Option`
    /// retained on `self` for the later TBD decision; the mapping is
    /// behavior-neutral today because classification carries settability
    /// without consulting it.
    #[must_use]
    pub fn to_ax_facts(&self, modal_fallback: bool) -> Option<AxFacts> {
        Some(AxFacts {
            role: self.role.clone(),
            subrole: self.subrole.clone(),
            // Raw AX fullscreen only. The derived borderless protection is
            // snapshot-side presentation evidence derived from the published
            // membership read; it never rides these raw classifier facts or
            // native Space/exit authority.
            fullscreen: self.fullscreen?,
            minimized: self.minimized?,
            modal: self.modal.unwrap_or(modal_fallback),
            size_settable: self.size_settable.unwrap_or(false),
            hints: self.size_hints(),
        })
    }

    /// Classifier CG inputs. `None` while layer or on-screen state is
    /// unknown (a missing CG join never defaults to layer 0: that would
    /// invent tileability).
    #[must_use]
    pub fn to_cg_facts(&self) -> Option<CgFacts> {
        Some(CgFacts {
            layer: self.cg_layer?,
            onscreen: self.cg_onscreen?,
        })
    }

    /// Hint vector from actually reported bounds only. Minimum rounds UP to
    /// whole units when positive and finite (ceil: never below the actual
    /// lower bound — flooring would understate the minimum and plan inside
    /// it); anything else is absent. Max is always absent (no probed
    /// source).
    #[must_use]
    pub fn size_hints(&self) -> WindowSizeHints {
        let ceil_positive = |v: f64| {
            if v.is_finite() && v > 0.0 {
                Some(v.ceil() as i32)
            } else {
                None
            }
        };
        WindowSizeHints {
            min_w: self.min_size.and_then(|(w, _)| ceil_positive(w)),
            min_h: self.min_size.and_then(|(_, h)| ceil_positive(h)),
            max_w: None,
            max_h: None,
        }
    }
}

/// Typed owner-app facts. No bundle strings cross except the neutral
/// `app_id` carried for v4 core classification (never a policy echo); no
/// titles, no content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeAppFacts {
    pub pid: u32,
    /// `NSRunningApplication.isHidden`.
    pub hidden: bool,
    pub activation_policy: ActivationPolicy,
    /// True only for the current process (M1 own-process-only): same bundle
    /// in a different process stays eligible. Never a bundle-wide filter.
    pub is_own_bundle: bool,
    /// Live bundle ID for the neutral v4 `appId` fact (`None` only when
    /// unreadable here; readers fail closed so this stays `Some` on success).
    pub app_id: Option<String>,
}

impl NativeAppFacts {
    #[must_use]
    pub fn to_app_facts(&self) -> AppFacts {
        AppFacts {
            hidden: self.hidden,
            activation_policy: self.activation_policy,
            is_own_bundle: self.is_own_bundle,
        }
    }

    /// Neutral v4 activation policy: `Unknown` maps to `None` (never
    /// inferred; unknown never excludes on its own).
    #[must_use]
    pub fn core_activation_policy(&self) -> Option<tiler_core::world_report::ActivationPolicy> {
        match self.activation_policy {
            ActivationPolicy::Regular => Some(tiler_core::world_report::ActivationPolicy::Regular),
            ActivationPolicy::Accessory => {
                Some(tiler_core::world_report::ActivationPolicy::Accessory)
            }
            ActivationPolicy::Prohibited => {
                Some(tiler_core::world_report::ActivationPolicy::Prohibited)
            }
            ActivationPolicy::Unknown => None,
        }
    }
}

/// Map a raw `NSApplicationActivationPolicy` discriminant (0=Regular,
/// 1=Accessory, 2=Prohibited) to the classifier policy. Anything else —
/// including unreadable — is `Unknown`, which never excludes on its own.
#[must_use]
pub const fn map_activation_policy(raw: i64) -> ActivationPolicy {
    match raw {
        0 => ActivationPolicy::Regular,
        1 => ActivationPolicy::Accessory,
        2 => ActivationPolicy::Prohibited,
        _ => ActivationPolicy::Unknown,
    }
}

/// One window's classifier inputs with its native facts attached. Returned
/// only by [`NativeReadOutcome::classify_all`], which refuses the whole
/// snapshot while any window is incomplete.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifiedRead {
    pub facts: NativeWindowFacts,
    pub ax: AxFacts,
    pub cg: CgFacts,
}

/// Why whole-snapshot classification refused: the first incomplete window
/// plus what it is missing. The caller preserves retained state (never an
/// empty or partial publish).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IncompleteRead {
    pub wid: u32,
    pub missing: &'static str,
}

impl std::fmt::Display for IncompleteRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "wid {} incomplete ({} unknown); refusing whole snapshot",
            self.wid, self.missing
        )
    }
}

impl std::error::Error for IncompleteRead {}

/// Fresh CG window-server entry for exactly one PID, from the full
/// title-free list read alongside the AX legs. Owner, layer, on-screen
/// state, and frame bounds ride together so a CG-alive window absent from
/// AX still carries fresh liveness evidence (never derived from AX wids).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CgWindowEntry {
    pub wid: u32,
    pub layer: i32,
    pub onscreen: bool,
    pub bounds: crate::ffi::CgBounds,
}

/// Outcome of one bounded per-app native read. `windows` carries every
/// joined window (partial facts included; classification gates
/// completeness separately via [`Self::classify_all`]). Any failed leg fails
/// the whole read with requested/observed/failed counts plus the first
/// cause, except a positively read non-standard auxiliary
/// ([`is_nonstandard_auxiliary`]), which is carried as a shape-only row and
/// never becomes a member; truncation past [`crate::config::MAX_WINDOWS`]
/// fails too (a capped subset must never publish as a complete replacement).
#[derive(Debug, Clone, PartialEq)]
pub struct NativeReadOutcome {
    pub pid: u32,
    pub requested: usize,
    pub observed: usize,
    pub failed: usize,
    pub first_cause: String,
    pub windows: Vec<NativeWindowFacts>,
    /// Fresh CG window-server identity inventory for exactly this PID,
    /// read from the full title-free list alongside the AX legs (never
    /// derived from AX wids). `true` only on a fresh complete read;
    /// `false` is explicit unreadable (unknown, never absence).
    pub cg_complete: bool,
    /// Sorted owner wids present in the fresh complete CG list
    /// (`cg_complete` true). Empty with `cg_complete` false carries no
    /// claim; empty with `cg_complete` true proves absence.
    pub cg_owner_wids: Vec<u32>,
    /// Fresh per-window CG evidence for exactly this PID (sorted by wid):
    /// the layer, on-screen state, and frame bounds behind
    /// `cg_owner_wids`. Empty with `cg_complete` false carries no claim.
    /// The snapshot builder joins these with fresh SLS membership for
    /// AX-absent CG-alive windows, so off-current liveness re-homes on
    /// fresh native facts instead of a stale home.
    pub cg_entries: Vec<CgWindowEntry>,
}

impl NativeReadOutcome {
    /// Map every window to classifier inputs, or refuse the WHOLE snapshot
    /// on the first incomplete window. Callers must use this (not a
    /// filter-map over [`NativeWindowFacts::to_ax_facts`]): silently
    /// omitting unreadable-but-live windows and publishing the rest as
    /// complete would invent their destruction downstream.
    pub fn classify_all(
        &self,
        modal_fallback: bool,
    ) -> Result<Vec<ClassifiedRead>, IncompleteRead> {
        let mut out = Vec::with_capacity(self.windows.len());
        for facts in &self.windows {
            // A positively read non-standard auxiliary is not a member:
            // its unread legs must not refuse the whole snapshot (it can
            // never tile or float). Unknown-role reads still refuse below.
            if facts.is_nonstandard_auxiliary() {
                continue;
            }
            let missing = if facts.fullscreen.is_none() {
                Some("fullscreen")
            } else if facts.minimized.is_none() {
                Some("minimized")
            } else if facts.cg_layer.is_none() || facts.cg_onscreen.is_none() {
                Some("cg-layer/onscreen")
            } else {
                None
            };
            if let Some(missing) = missing {
                return Err(IncompleteRead {
                    wid: facts.wid,
                    missing,
                });
            }
            let (Some(ax), Some(cg)) = (facts.to_ax_facts(modal_fallback), facts.to_cg_facts())
            else {
                // Unreachable while the checks above mirror the mapping
                // gates; kept as refusal (never a partial publish) so a
                // future gate drift fails closed.
                return Err(IncompleteRead {
                    wid: facts.wid,
                    missing: "mapping",
                });
            };
            out.push(ClassifiedRead {
                facts: facts.clone(),
                ax,
                cg,
            });
        }
        Ok(out)
    }
}

fn messaging_secs() -> f32 {
    crate::runtime_types::AX_CALL_TIMEOUT.as_secs_f32().max(0.5)
}

/// Read owner-app facts on the caller (main) thread: hidden state plus
/// activation policy over public AppKit plus the own-process verdict and the
/// neutral bundle ID for v4 `appId`. No AX, no titles. Missing/empty bundles
/// are truthful unknown (`app_id: None`, never an error on that leg alone):
/// own exclusion is pid-equality only, never a bundle comparison. Only genuine
/// native read/liveness failures (hidden/policy lookup) fail closed.
///
/// The scoped backend also calls this on its owning per-app AX thread (one
/// justified off-main exception): every read underneath is an
/// `NSRunningApplication` model-object lookup with no view, window,
/// runloop, or notification involvement. All other AppKit/UI reads stay
/// main-thread-only.
pub fn read_app_facts(pid: u32) -> Result<NativeAppFacts, String> {
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(format!("refusing out-of-range pid {pid}"));
    }
    let pid_i32 = pid as i32;
    let hidden = crate::ffi::app_hidden_for_pid(pid_i32)?;
    let policy_raw = crate::ffi::activation_policy_raw_for_pid(pid_i32)?;
    let bundle = crate::ffi::bundle_id_for_pid(pid_i32).filter(|b| !b.is_empty());
    // Own-process-only suppression (M1): same bundle in a different process
    // stays eligible. The classifier omits only the current process; a
    // missing bundle is unknown app_id, never assumed own and never an
    // error on that leg alone.
    let is_own_bundle = pid == std::process::id();
    Ok(NativeAppFacts {
        pid,
        hidden,
        activation_policy: map_activation_policy(policy_raw),
        is_own_bundle,
        app_id: bundle,
    })
}

/// Bound check for a window-list read: a list past
/// [`crate::config::MAX_WINDOWS`] fails outright. A truncated subset must
/// never publish as a complete replacement (the missing tail would invent
/// destruction downstream). Pure: unit-tested without live state.
pub(crate) fn check_window_bound(requested: usize) -> Result<(), String> {
    if requested > crate::config::MAX_WINDOWS {
        return Err(format!(
            "requested {requested} exceeds bound {}: refusing truncated subset",
            crate::config::MAX_WINDOWS
        ));
    }
    Ok(())
}

/// Fresh CG liveness inventory for exactly one bound PID from the full
/// title-free window-server list (never derived from AX wids: the caller
/// passes the full `cg_window_list_basic()` read). Returns completeness
/// plus the sorted owner wids. `Err` (unreadable list) is explicit
/// unreadable: `(false, empty)` claims nothing, never absence. Pure for
/// the injectable seam.
pub(crate) fn cg_owner_inventory(
    pid: u32,
    cg_result: &Result<Vec<crate::ffi::CgWindowBasic>, String>,
) -> (bool, Vec<u32>) {
    match cg_result {
        Ok(list) => {
            let mut owned: Vec<u32> = list
                .iter()
                .filter(|w| w.pid == pid)
                .map(|w| w.wid)
                .collect();
            owned.sort_unstable();
            owned.dedup();
            (true, owned)
        }
        Err(_) => (false, Vec::new()),
    }
}
/// Read one app's window facts on the calling (per-app AX owner) thread.
/// Every `AxElement` is constructed, used, and dropped here; only owned
/// plain data returns. CG owner/layer/on-screen join by exact `(wid, pid)`
/// over the title-free list; a missing join leaves CG facts unknown (the
/// classification gate refuses the snapshot, it never defaults to layer 0).
/// The full CG list is read once per read for the owner identity
/// inventory below (never derived from AX wids); an unreadable list keeps
/// the AX legs but marks the oracle unreadable (unknown, never absence).
///
/// Retaining variant [`read_app_window_facts_retaining`] returns the EXACT
/// enumerated/read handles from this same successful enumeration for anchor
/// admission (no second join); this wrapper drops those handles on the
/// calling owner thread for plain-data callers.
pub fn read_app_window_facts(pid: u32) -> Result<NativeReadOutcome, String> {
    if !crate::stage_timing::enabled() {
        return read_app_window_facts_with_cg(pid, cg_window_list_basic());
    }
    let cg_start = crate::stage_timing::now_us();
    let cg_result = cg_window_list_basic();
    crate::stage_timing::add_cg(crate::stage_timing::now_us().saturating_sub(cg_start), 1);
    let ax_start = crate::stage_timing::now_us();
    let outcome = read_app_window_facts_with_cg(pid, cg_result);
    crate::stage_timing::add_ax_read(crate::stage_timing::now_us().saturating_sub(ax_start), 1);
    outcome
}

/// Owner-thread retaining read: the EXACT `AxElement` handles enumerated
/// and read in this same genuine snapshot alongside their plain facts. The
/// handles feed the snapshot-side caption probe (and anchor admission), so
/// the derived borderless rule pays no second enumeration. Returns
/// `(outcome, retained)` where `retained` holds one handle per
/// successfully read member wid (first handle wins on duplicate wids;
/// failed legs retain nothing; a non-standard auxiliary retains nothing —
/// it is never a capture subject). Handles stay on the calling owner thread
/// and must be consumed there (anchor admission); they are never sent to
/// another thread (e.g. never via `EngineJob` — `AxElement` is `!Send`). On
/// `Err` nothing retains (handles drop here on the owner thread).
pub fn read_app_window_facts_retaining(
    pid: u32,
) -> Result<(NativeReadOutcome, Vec<(u32, AxElement)>), String> {
    if !crate::stage_timing::enabled() {
        return read_app_window_facts_with_cg_retaining(pid, cg_window_list_basic());
    }
    let cg_start = crate::stage_timing::now_us();
    let cg_result = cg_window_list_basic();
    crate::stage_timing::add_cg(crate::stage_timing::now_us().saturating_sub(cg_start), 1);
    let ax_start = crate::stage_timing::now_us();
    let outcome = read_app_window_facts_with_cg_retaining(pid, cg_result);
    crate::stage_timing::add_ax_read(crate::stage_timing::now_us().saturating_sub(ax_start), 1);
    outcome
}

/// Injectable CG seam for the oracle: production passes the fresh full
/// `cg_window_list_basic()` read; tests pass explicit `Ok`/`Err` values.
/// Only this PID's wids enter the inventory, sorted and deduplicated.
/// Plain-data wrapper over [`read_app_window_facts_with_cg_retaining`]:
/// drops the exact retained handles on the calling owner thread.
pub fn read_app_window_facts_with_cg(
    pid: u32,
    cg_result: Result<Vec<crate::ffi::CgWindowBasic>, String>,
) -> Result<NativeReadOutcome, String> {
    read_app_window_facts_with_cg_retaining(pid, cg_result).map(|(outcome, _)| outcome)
}

/// Injectable retaining seam: same enumeration as
/// [`read_app_window_facts_with_cg`] but also returns the EXACT
/// enumerated/read `AxElement` handles from this same successful snapshot.
/// Handles stay on the calling owner thread (never sent elsewhere); `Err`
/// retains nothing.
pub fn read_app_window_facts_with_cg_retaining(
    pid: u32,
    cg_result: Result<Vec<crate::ffi::CgWindowBasic>, String>,
) -> Result<(NativeReadOutcome, Vec<(u32, AxElement)>), String> {
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(format!("refusing out-of-range pid {pid}"));
    }
    let pid_i32 = pid as i32;
    let Some(app) = AxElement::application(pid_i32) else {
        return Err(format!("no AX element for pid {pid}"));
    };
    if ax_set_messaging_timeout(&app, messaging_secs()) != 0 {
        return Err(format!(
            "pid {pid}: messaging timeout unset before window join"
        ));
    }
    let windows = app
        .windows()
        .map_err(|code| format!("pid {pid}: windows: {}", crate::ffi::ax_error_name(code)))?;
    // Bound BEFORE any join: an over-bound list fails outright (retained
    // state preserved), never a silently truncated subset.
    check_window_bound(windows.len())?;
    // Title-free CG list once per read; an unreadable list leaves every
    // window's CG facts unknown (gated later), it never fails the AX legs.
    // The owner inventory records explicit completeness: success carries
    // exactly this PID's wids from the FULL list; failure carries
    // unreadable (unknown, never absence).
    let (cg_complete, cg_owner_wids) = cg_owner_inventory(pid, &cg_result);
    let cg_list = cg_result.unwrap_or_default();
    // Fresh per-window CG evidence for exactly this PID (sorted by wid):
    // the layer, on-screen state, and frame bounds behind the inventory.
    // Unreadable lists carry nothing (unknown, never absence).
    let mut cg_entries: Vec<CgWindowEntry> = cg_list
        .iter()
        .filter(|w| w.pid == pid)
        .map(|w| CgWindowEntry {
            wid: w.wid,
            layer: w.layer,
            onscreen: w.onscreen,
            bounds: w.bounds,
        })
        .collect();
    cg_entries.sort_by_key(|e| e.wid);
    cg_entries.dedup_by_key(|e| e.wid);
    let requested = windows.len();
    let mut out = Vec::new();
    let mut retained: Vec<(u32, AxElement)> = Vec::new();
    let mut retained_seen = std::collections::BTreeSet::new();
    let mut failed = 0usize;
    let mut first_cause = String::new();
    let mut fail = |cause: String| {
        failed += 1;
        if first_cause.is_empty() {
            first_cause = cause;
        }
    };
    for window in windows {
        // Finite timeout before the join and every read on this object; a
        // refusal skips the narrow read, never an unbounded one.
        if ax_set_messaging_timeout(&window, messaging_secs()) != 0 {
            fail("messaging timeout unset".to_owned());
            continue;
        }
        let Some(wid) = ax_window_id(&window) else {
            fail("window identity join failed".to_owned());
            continue;
        };
        // Kind before the member legs: a positively read non-standard
        // auxiliary (`AXWindow`/`AXUnknown`) is not a snapshot member, so
        // its frame/min/max/fullscreen/minimized legs are irrelevant and
        // must not refuse the whole read. Capture3's fullscreen proxy is
        // exactly this shape and its admission is decided by identity plus
        // kind alone; an unknown kind stays fail-closed below.
        let role = ax_string_attribute(&window, "AXRole").ok().flatten();
        let subrole = ax_string_attribute(&window, "AXSubrole").ok().flatten();
        let joined_cg = cg_entries
            .binary_search_by_key(&wid, |e| e.wid)
            .ok()
            .map(|i| &cg_entries[i]);
        if is_nonstandard_auxiliary(role.as_deref(), subrole.as_deref()) {
            // Shape-only row (identity plus the CG join; no AX member leg,
            // no anchor): the snapshot producer omits it, and it must not
            // fail the read for a missing frame or fact leg.
            out.push(NativeWindowFacts {
                wid,
                role,
                subrole,
                fullscreen: None,
                minimized: None,
                modal: None,
                size_settable: None,
                min_size: None,
                max_size: None,
                frame: None,
                cg_layer: joined_cg.map(|w| w.layer),
                cg_onscreen: joined_cg.map(|w| w.onscreen),
            });
            continue;
        }
        let frame = match ax_get_frame(&window) {
            Ok(frame) => Some(frame),
            Err(code) => {
                fail(crate::ffi::ax_error_name(code));
                continue;
            }
        };
        // Fact legs carry unknowns as `None`; only frame/identity fail the
        // window. The min leg distinguishes unsupported (stays `None`,
        // advisory) from transient failures (fail the window, hence the
        // read, preserving retained state); classification gates
        // completeness for the rest via `classify_all`.
        let min_size = match ax_min_size(&window) {
            Ok(bound) => bound,
            Err(code) => {
                fail(crate::ffi::ax_error_name(code));
                continue;
            }
        };
        let raw_fullscreen = ax_fullscreen_state(&window).ok();
        out.push(NativeWindowFacts {
            wid,
            role,
            subrole,
            fullscreen: raw_fullscreen,
            minimized: ax_bool_attribute(&window, "AXMinimized").ok(),
            modal: ax_bool_attribute(&window, "AXModal").ok(),
            size_settable: ax_is_size_settable(&window).ok(),
            min_size,
            max_size: None,
            frame,
            cg_layer: joined_cg.map(|w| w.layer),
            cg_onscreen: joined_cg.map(|w| w.onscreen),
        });
        // Retain the EXACT handle read above (same enumeration, same
        // object). First handle wins on duplicate wids: the duplicate facts
        // row stays (existing shape) but only the first subject anchors, so
        // the second subject withholds fail-closed.
        if retained_seen.insert(wid) {
            retained.push((wid, window));
        }
    }
    if failed > 0 {
        return Err(format!(
            "pid {pid}: requested {requested} observed {} failed {failed}: {first_cause}",
            out.len()
        ));
    }
    let outcome = NativeReadOutcome {
        pid,
        requested,
        observed: out.len(),
        failed,
        first_cause,
        windows: out,
        cg_complete,
        cg_owner_wids,
        cg_entries,
    };
    Ok((outcome, retained))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classifier::{ClassifiedWindow, Disposition, classify_window};

    fn full_facts() -> NativeWindowFacts {
        NativeWindowFacts {
            wid: 7,
            role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
            subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
            fullscreen: Some(false),
            minimized: Some(false),
            modal: Some(false),
            size_settable: Some(true),
            min_size: None,
            max_size: None,
            frame: Some(crate::ffi::AxFrame {
                x: 0.0,
                y: 0.0,
                w: 800.0,
                h: 600.0,
            }),
            cg_layer: Some(0),
            cg_onscreen: Some(true),
        }
    }

    #[test]
    fn incomplete_reads_do_not_publish() {
        // Unknown fullscreen or minimized never maps: the gate returns None
        // so no subset publishes as a complete replacement.
        let mut facts = full_facts();
        facts.fullscreen = None;
        assert!(facts.to_ax_facts(false).is_none());
        facts.fullscreen = Some(false);
        facts.minimized = None;
        assert!(facts.to_ax_facts(false).is_none());
        // Unknown CG join never defaults to layer 0.
        facts.minimized = Some(false);
        facts.cg_layer = None;
        assert!(facts.to_cg_facts().is_none());
        facts.cg_layer = Some(0);
        facts.cg_onscreen = None;
        assert!(facts.to_cg_facts().is_none());
    }

    #[test]
    fn modal_fallback_is_explicit_at_the_call_site() {
        let mut facts = full_facts();
        facts.modal = None;
        let assume_plain = facts.to_ax_facts(false).expect("maps with fallback");
        assert!(!assume_plain.modal);
        let assume_modal = facts.to_ax_facts(true).expect("maps with fallback");
        assert!(assume_modal.modal);
        facts.modal = Some(true);
        assert!(facts.to_ax_facts(false).expect("known modal").modal);
    }

    #[test]
    fn settability_is_carried_never_consulted() {
        // TBD lane pin at the mapping boundary: either settability maps to
        // byte-identical classifier observations (see
        // `classifier::settable_only_lane_tiles_identically_either_way`).
        let mut settable = full_facts();
        let mut unsettable = full_facts();
        settable.size_settable = Some(true);
        unsettable.size_settable = Some(false);
        let cg = CgFacts::normal();
        let app = AppFacts::regular();
        let frame = crate::classifier::WindowFrame {
            wid: 7,
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        };
        let a: ClassifiedWindow = classify_window(
            frame,
            &settable.to_ax_facts(false).expect("complete"),
            &cg,
            &app,
        );
        let b: ClassifiedWindow = classify_window(
            frame,
            &unsettable.to_ax_facts(false).expect("complete"),
            &cg,
            &app,
        );
        assert_eq!(a.disposition, Disposition::Tile);
        assert_eq!(a.to_observed(), b.to_observed());
        // Unknown settability maps (documented `false`) while the raw fact
        // stays unknown on the struct for the later decision.
        unsettable.size_settable = None;
        let mapped = unsettable.to_ax_facts(false).expect("maps");
        assert!(!mapped.size_settable);
        assert_eq!(unsettable.size_settable, None);
    }

    #[test]
    fn min_size_fills_hints_max_stays_absent() {
        let mut facts = full_facts();
        // Ceil, never floor: the hint must not understate the actual lower
        // bound (planning inside the true minimum would drift).
        facts.min_size = Some((640.7, 480.2));
        let hints = facts.size_hints();
        assert_eq!((hints.min_w, hints.min_h), (Some(641), Some(481)));
        // Exact integers pass through unchanged.
        facts.min_size = Some((640.0, 480.0));
        let hints = facts.size_hints();
        assert_eq!((hints.min_w, hints.min_h), (Some(640), Some(480)));
        assert_eq!((hints.max_w, hints.max_h), (None, None));
        // Non-positive/non-finite minimums are absent, never zero hints.
        for bad in [
            Some((0.0, 480.0)),
            Some((-1.0, 480.0)),
            Some((f64::NAN, 480.0)),
            Some((f64::INFINITY, 480.0)),
            None,
        ] {
            facts.min_size = bad;
            let hints = facts.size_hints();
            if bad.is_none() {
                assert_eq!(hints, WindowSizeHints::none());
            } else {
                assert_eq!(hints.min_w, None, "bad min {bad:?}");
            }
        }
        // Max is never probed: always absent even with a minimum present.
        facts.min_size = Some((640.0, 480.0));
        facts.max_size = None;
        assert!(facts.size_hints().max_w.is_none());
        assert!(facts.size_hints().max_h.is_none());
    }

    #[test]
    fn activation_policy_mapping_matches_ns_values() {
        assert_eq!(map_activation_policy(0), ActivationPolicy::Regular);
        assert_eq!(map_activation_policy(1), ActivationPolicy::Accessory);
        assert_eq!(map_activation_policy(2), ActivationPolicy::Prohibited);
        for raw in [-1, 3, 99, i64::MIN, i64::MAX] {
            assert_eq!(
                map_activation_policy(raw),
                ActivationPolicy::Unknown,
                "raw {raw}"
            );
        }
    }

    #[test]
    fn app_facts_map_without_bundle_strings() {
        let native = NativeAppFacts {
            pid: 4242,
            hidden: false,
            activation_policy: ActivationPolicy::Regular,
            is_own_bundle: false,
            app_id: Some("com.example.app".to_owned()),
        };
        let app = native.to_app_facts();
        assert!(!app.hidden);
        assert!(!app.is_own_bundle);
        assert_eq!(app.activation_policy, ActivationPolicy::Regular);
        assert_eq!(
            native.core_activation_policy(),
            Some(tiler_core::world_report::ActivationPolicy::Regular)
        );
        assert_eq!(native.app_id.as_deref(), Some("com.example.app"));
    }

    #[test]
    fn readers_refuse_reserved_pids_before_any_native_touch() {
        assert!(read_app_facts(0).is_err());
        assert!(read_app_facts(1).is_err());
        assert!(read_app_window_facts(0).is_err());
        assert!(read_app_window_facts(1).is_err());
        assert!(read_app_window_facts(u32::MAX).is_err());
    }

    #[test]
    fn over_bound_window_lists_refuse_truncation() {
        // A capped subset must never publish as complete: past the bound
        // the read fails outright (retained state preserved downstream).
        assert!(check_window_bound(0).is_ok());
        assert!(check_window_bound(crate::config::MAX_WINDOWS).is_ok());
        let err = check_window_bound(crate::config::MAX_WINDOWS + 1).unwrap_err();
        assert!(err.contains("refusing truncated subset"), "{err}");
    }

    fn complete_outcome() -> NativeReadOutcome {
        NativeReadOutcome {
            pid: 4242,
            requested: 1,
            observed: 1,
            failed: 0,
            first_cause: String::new(),
            windows: vec![full_facts()],
            cg_complete: true,
            cg_owner_wids: vec![7],
            cg_entries: Vec::new(),
        }
    }

    #[test]
    fn classify_all_maps_complete_snapshots() {
        let outcome = complete_outcome();
        let mapped = outcome.classify_all(false).expect("complete maps");
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].facts.wid, 7);
        assert!(!mapped[0].ax.fullscreen);
        assert_eq!(mapped[0].cg.layer, 0);
    }

    #[test]
    fn classify_all_refuses_whole_snapshot_on_first_gap() {
        // Each required unknown names its window and missing fact; nothing
        // partial publishes (no silent filter-map omission).
        let mut outcome = complete_outcome();
        outcome.windows[0].fullscreen = None;
        let err = outcome.classify_all(false).unwrap_err();
        assert_eq!((err.wid, err.missing), (7, "fullscreen"));

        let mut outcome = complete_outcome();
        outcome.windows[0].minimized = None;
        let err = outcome.classify_all(false).unwrap_err();
        assert_eq!((err.wid, err.missing), (7, "minimized"));

        let mut outcome = complete_outcome();
        outcome.windows[0].cg_layer = None;
        let err = outcome.classify_all(false).unwrap_err();
        assert_eq!((err.wid, err.missing), (7, "cg-layer/onscreen"));
        assert!(err.to_string().contains("refusing whole snapshot"));

        // Unknown modal still maps via the explicit fallback (never a gap).
        let mut outcome = complete_outcome();
        outcome.windows[0].modal = None;
        assert_eq!(outcome.classify_all(false).expect("maps").len(), 1);
    }

    #[test]
    fn cg_owner_inventory_filters_sorts_and_names_unreadable() {
        use crate::ffi::{CgBounds, CgWindowBasic};
        let entry = |wid: u32, pid: u32| CgWindowBasic {
            wid,
            pid,
            layer: 0,
            onscreen: true,
            bounds: CgBounds {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
            },
        };
        // Full list filters to exactly the bound PID, sorted and deduped
        // (never derived from AX wids: other PIDs never leak in).
        let full = Ok(vec![
            entry(9, 4242),
            entry(7, 4242),
            entry(7, 4242),
            entry(3, 9999),
        ]);
        assert_eq!(cg_owner_inventory(4242, &full), (true, vec![7, 9]));
        assert_eq!(cg_owner_inventory(9999, &full), (true, vec![3]));
        // Success with no owner rows is complete absence (provable gone).
        let none: Result<Vec<CgWindowBasic>, String> = Ok(vec![entry(3, 9999)]);
        assert_eq!(cg_owner_inventory(4242, &none), (true, Vec::new()));
        // Unreadable names itself (unknown, never absence).
        let down: Result<Vec<CgWindowBasic>, String> = Err("cg down".to_owned());
        assert_eq!(cg_owner_inventory(4242, &down), (false, Vec::new()));
    }

    #[test]
    fn injectable_cg_seam_refuses_reserved_pids_before_any_native_touch() {
        use crate::ffi::{CgBounds, CgWindowBasic};
        let full: Result<Vec<CgWindowBasic>, String> = Ok(vec![CgWindowBasic {
            wid: 7,
            pid: 4242,
            layer: 0,
            onscreen: true,
            bounds: CgBounds {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
            },
        }]);
        // Reserved PIDs refuse before any native touch, live or faked.
        assert!(read_app_window_facts_with_cg(0, full.clone()).is_err());
        assert!(read_app_window_facts_with_cg(1, full.clone()).is_err());
        assert!(read_app_window_facts_with_cg(u32::MAX, full).is_err());
        let down: Result<Vec<CgWindowBasic>, String> = Err("cg down".to_owned());
        assert!(read_app_window_facts_with_cg(0, down).is_err());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn off_macos_readers_fail_closed_without_native_state() {
        // Stub AX builds no elements and the CG list is unsupported: both
        // readers fail with named causes, never empty claims.
        assert!(read_app_window_facts(4242).is_err());
        assert!(read_app_facts(4242).is_err());
    }

    fn display_rect(x: i32, y: i32, w: i32, h: i32) -> tiler_core::geometry::Rect {
        tiler_core::geometry::Rect { x, y, w, h }
    }

    fn ax_frame(x: f64, y: f64, w: f64, h: f64) -> crate::ffi::AxFrame {
        crate::ffi::AxFrame { x, y, w, h }
    }

    #[test]
    fn borderless_frame_match_rounds_v2_whole_points_against_full_display() {
        use crate::ffi::AxFrame;
        let display = [display_rect(0, 0, 1920, 1080)];
        assert!(frame_matches_full_display(
            &AxFrame {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            },
            &display
        ));
        // Menu-bar-inclusive full display, never the 25px-shorter work area.
        assert!(!frame_matches_full_display(
            &ax_frame(0.0, 25.0, 1920.0, 1055.0),
            &display
        ));
        // Fractional edges round independently to nearest whole point:
        // 0.4 down and 0.6 up still converge on the exact display frame.
        assert!(frame_matches_full_display(
            &ax_frame(0.4, 0.4, 1919.6, 1079.6),
            &display
        ));
        let shifted = [display_rect(1, 1, 1920, 1080)];
        assert!(frame_matches_full_display(
            &ax_frame(0.6, 0.6, 1920.4, 1080.4),
            &shifted
        ));
        // A near miss never rounds into the full display.
        assert!(!frame_matches_full_display(
            &ax_frame(0.4, 0.4, 1919.4, 1079.4),
            &display
        ));
        // Negative display origins compare exactly, never by absolute value.
        let left = [display_rect(-1920, 0, 1920, 1080)];
        assert!(frame_matches_full_display(
            &ax_frame(-1919.6, 0.4, 1919.6, 1079.6),
            &left
        ));
        assert!(!frame_matches_full_display(
            &ax_frame(0.0, 0.0, 1920.0, 1080.0),
            &left
        ));
    }

    #[test]
    fn borderless_home_is_three_way_and_empty_membership_never_panics() {
        let readable = [(11u64, true)];
        // An empty list is documented unknown home (never an index panic)
        // and makes no derived claim: the existing membership fence holds.
        assert_eq!(borderless_home(&[], readable), BorderlessHome::Unknown);
        assert_eq!(borderless_home(&[11], readable), BorderlessHome::User);
        // A homed-but-unreadable Space type is uncertainty, not clear.
        assert_eq!(
            borderless_home(&[11], [(11, false)]),
            BorderlessHome::Unknown
        );
        assert_eq!(
            borderless_home(&[11], [(12, true)]),
            BorderlessHome::Elsewhere
        );
        assert_eq!(
            borderless_home(&[11, 12], readable),
            BorderlessHome::Elsewhere
        );
        // Shared-display duplicate rows: readable duplicates stay user; a
        // type-gap duplicate keeps uncertainty.
        assert_eq!(
            borderless_home(&[11], [(11, true), (11, true)]),
            BorderlessHome::User
        );
        assert_eq!(
            borderless_home(&[11], [(11, true), (11, false)]),
            BorderlessHome::Unknown
        );

        // Local legs gate every verdict; unknown membership on a matched
        // full-display frame never claims derived protection (the pre-write
        // fence holds) and pays no caption read.
        assert!(!borderless_fullscreen_protected(
            Some(false),
            true,
            true,
            BorderlessHome::Unknown,
            || panic!("no caption read without an exact user home")
        ));
        assert!(!borderless_fullscreen_protected(
            Some(false),
            true,
            false,
            BorderlessHome::User,
            || panic!("no caption read without a frame match")
        ));
        assert!(!borderless_fullscreen_protected(
            Some(false),
            false,
            true,
            BorderlessHome::User,
            || panic!("no caption read without the CG identity join")
        ));
        assert!(!borderless_fullscreen_protected(
            Some(true),
            true,
            true,
            BorderlessHome::User,
            || panic!("native fullscreen never derives protection")
        ));
        assert!(!borderless_fullscreen_protected(
            None,
            true,
            true,
            BorderlessHome::User,
            || panic!("unknown raw fullscreen never derives protection")
        ));
    }

    #[test]
    fn borderless_caption_probe_is_paid_only_for_an_exact_readable_user_home() {
        use std::cell::Cell;
        let probes = Cell::new(0);
        let probe = |present: Option<bool>| {
            probes.set(probes.get() + 1);
            present
        };
        // Local mismatch, unknown home, and positively elsewhere all skip
        // the probe entirely and never claim derived protection.
        assert!(!borderless_fullscreen_protected(
            Some(true),
            true,
            true,
            BorderlessHome::User,
            || probe(Some(false))
        ));
        assert!(!borderless_fullscreen_protected(
            Some(false),
            true,
            true,
            BorderlessHome::Unknown,
            || probe(Some(true))
        ));
        assert!(!borderless_fullscreen_protected(
            Some(false),
            true,
            true,
            BorderlessHome::Elsewhere,
            || probe(Some(true))
        ));
        assert_eq!(probes.get(), 0);
        // Exact readable user home: absent protects, present clears, and a
        // missing probe protects (never clears on read uncertainty).
        assert!(borderless_fullscreen_protected(
            Some(false),
            true,
            true,
            BorderlessHome::User,
            || probe(Some(false))
        ));
        assert!(!borderless_fullscreen_protected(
            Some(false),
            true,
            true,
            BorderlessHome::User,
            || probe(Some(true))
        ));
        assert!(borderless_fullscreen_protected(
            Some(false),
            true,
            true,
            BorderlessHome::User,
            || probe(None)
        ));
        assert_eq!(probes.get(), 3);
    }

    #[test]
    fn raw_classifier_facts_keep_raw_fullscreen_not_derived_presentation() {
        let mut facts = full_facts();
        assert!(
            !facts
                .to_ax_facts(false)
                .expect("complete facts map")
                .fullscreen,
            "raw false never reads as derived fullscreen here"
        );
        facts.fullscreen = Some(true);
        assert!(
            facts
                .to_ax_facts(false)
                .expect("complete facts map")
                .fullscreen,
            "native fullscreen stays truthful on the raw leg"
        );
    }
}
