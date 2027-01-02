#![forbid(unsafe_code)]

//! Menu-bar workspace indicator: pure projection, occupancy summary, click
//! mapping, and startup configuration.
//!
//! One native status item shows every existing native Space in native order
//! as directly clickable slots in one drawn menu-bar image (plain numbers,
//! current distinctly highlighted, occupancy treatments distinct even with
//! icons off); the on-demand dropdown menu renders the shared app-menu
//! rows (`tiler_core::app_menu::app_menu_rows`: status fallback, current
//! toggle, new-workspace defaults, per-output workspace groups, Settings,
//! Quit) for accessibility and alternate clicks. Selection reuses the
//! guarded engine lane ([`crate::workspace_select`]): a segment click submits the same
//! armed [`crate::runtime_types::InputSemanticAction`] the tap submits, so
//! the unarmed, output identity, capability, drift, and verified-arrival
//! rules all apply unchanged. No synthetic trailing workspace is ever added, no
//! trailing lifecycle is managed, and no preference file is written.
//!
//! Appearance policy (rendered natively in [`crate::ffi`], read back from
//! the live render state by fixtures — never from a cached model):
//! - Order is native order, titles are 1-based ordinals with an explicit
//!   `'?'` suffix if and only if occupancy is Unknown (e.g. `"2?"`);
//!   numeric labels otherwise. Icons (when the flag resolves one) ride
//!   LEFT of the number, never replacing it.
//! - Current is orthogonal and unmissable: a drawn rounded border plus
//!   bold title.
//! - Occupancy is a second channel, distinct with icons off: Occupied reads
//!   full-alpha bold, Empty reads dimmed-alpha regular, Unknown reads
//!   full-alpha regular plus the `'?'` title suffix (the text hue stays the
//!   label colour — only its alpha follows the treatment — so the suffix is
//!   the honest Unknown marker, not a hue). Unknown is never dimmed
//!   like Empty and never bold like Occupied (unless also current, where
//!   the border plus bold are the current channel and `'?'` still names the
//!   Unknown occupancy).
//! - Positions past the armed `1..=9` select range stay visible but disabled
//!   (no armed route — clicking one must refuse, never select wrong).
//!
//! Occupancy is conservative: a Space reads `Occupied` only on a proven
//! positively-sized member window homed exactly to it; any unreadable
//! membership or unreadable/zero-area geometry reads `Unknown`, which must
//! never be presented as empty. Production occupancy comes from the
//! retained engine domains (managed windows only — the same homing the
//! engine plans from, current and hidden alike), never from an independent
//! desktop scan: [`summarize_retained`] maps one engine occupancy report
//! over the native row, and any unproven frame (no report, revision drift,
//! domain unknown) reads `Unknown`. The older live CG/SLS scan
//! ([`summarize_spaces`]/[`scan_space_state`]) survives ONLY as the
//! read-only `workspace-indicator-status` fixture's explicitly-labelled
//! live-scan evidence — never as retained-state evidence.
//!
//! Representative application identity is a bundle ID only (never a title):
//! the frontmost PID's member wins when it sits on the Space, else the
//! lowest `(pid, wid)` member. Deterministic over the same enumeration, so
//! the icon flag renders a stable image per Space. Nothing here logs bundle
//! IDs, titles, or paths; callers must keep them out of every log line.
//!
//! Click identity: every rendered segment binds an immutable
//! [`IndicatorClick`] (slot kind plus 1-based position, expected SID, UI
//! generation, and topology revision at render time).
//! [`resolve_indicator_click`] routes by the rendered kind alone:
//! numbered clicks resolve only through [`resolve_click`], trailing clicks
//! only through [`resolve_trailing_click`] — stale numbered clicks refuse
//! instead of falling back to trailing creation. Any payload resolved
//! against a different generation or revision refuses — a rebuild between
//! render and drain discards stale instead of selecting the wrong Space.
//! The engine claim and the native drain carry the same binding (see
//! [`crate::runtime_types::ClaimedSelect`]), so an ordinal is never
//! interpreted against a different generation there either.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::runtime_types::InputSemanticAction;

/// Explain a host-level native gesture refusal without changing action
/// admission. Mission Control still handles eligible existing-Space switches.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn native_capability_notice(macos_major: Option<u32>) -> Option<String> {
    if crate::space_switch_candidate_27::candidate_27_allowed(macos_major).is_ok() {
        return None;
    }
    crate::space_switch_edges::gesture_payload_allowed(macos_major)
        .err()
        .map(|reason| {
            format!(
                "Native workspaces unavailable on this macOS: {reason}. Eligible existing Spaces can still be switched through Mission Control."
            )
        })
}

// -- Startup configuration ---------------------------------------------------

/// Which rows the indicator shows. Default [`IndicatorMode::All`]: every
/// existing native Space in native order, including empty ones.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IndicatorMode {
    /// Every existing native Space in native order (default).
    #[default]
    All,
    /// Only the current Space (space-constrained menu bars).
    Current,
    /// No status item at all.
    Off,
}

impl IndicatorMode {
    /// Parse one CLI/file mode token (case-insensitive).
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "current" | "current-only" | "current_only" => Ok(Self::Current),
            "off" => Ok(Self::Off),
            other => Err(format!(
                "unknown --workspace-indicator '{other}' (expected all|current|off)"
            )),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Current => "current",
            Self::Off => "off",
        }
    }
}

/// Raw indicator selections (all unset = defaults; the settings file fills
/// the gaps in `main`, then startup config — the
/// [`crate::dev_selection::BorderCli`] shape).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndicatorCli {
    /// Display mode (`Some` via `--workspace-indicator all|current|off`).
    pub mode: Option<IndicatorMode>,
    /// Representative app icons (`Some(true)` via
    /// `--workspace-indicator-icons`, `Some(false)` via
    /// `--no-workspace-indicator-icons`).
    pub icons: Option<bool>,
}

/// Resolved indicator options. Startup-only: a running session never
/// re-reads them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndicatorOptions {
    pub mode: IndicatorMode,
    pub icons: bool,
}

/// Merge CLI selections over the settings file: an explicitly passed CLI
/// flag always wins; otherwise the file value applies; otherwise the
/// built-in default (all rows, no icons).
pub fn resolve_indicator_config(
    cli: &IndicatorCli,
    file: Option<&crate::dev_selection::WorkspaceIndicatorSettings>,
) -> Result<IndicatorOptions, String> {
    Ok(IndicatorOptions {
        mode: cli.mode.or(file.and_then(|f| f.mode)).unwrap_or_default(),
        icons: cli.icons.or(file.and_then(|f| f.icons)).unwrap_or(false),
    })
}

// -- Projection ---------------------------------------------------------------

/// Conservative per-Space occupancy. `Unknown` must never be presented as
/// empty: it names unreadable membership or unreadable/zero-area geometry,
/// never absence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceOccupancy {
    Occupied,
    Empty,
    Unknown,
}

/// One projected menu row: plain 1-based ordinal, highlight, occupancy, and
/// whether a click may dispatch. Positions past the armed `1..=9` select
/// range are shown but never dispatched (no armed route — clicking one
/// must refuse, never select wrong). Core-order rows (see
/// [`project_core_indicator`]) additionally carry their immutable core
/// identity in `core`: the driver generation-scoped side-table the drain
/// resolves through — the FFI click stays a `Copy` native positional
/// token, never a heap id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndicatorRow {
    /// 1-based UNIQUE render slot across the whole item (the menu/segment
    /// tag and the click payload position). A grouped multi-display render
    /// assigns slots sequentially across groups, so two displays can both
    /// show ordinal 1 without colliding; a single-display render keeps
    /// slot == ordinal exactly as before.
    pub position: usize,
    /// 1-based ordinal the row SHOWS within its own output group (the
    /// native ordinal for native-order rows, the core ordinal for
    /// core-order rows). Title rendering and the armed `1..=9` range read
    /// this, never the global slot.
    pub ordinal: usize,
    /// Native anchor SID: the bound desktop for bound rows, the
    /// render-time native last for spare rows, `0` for unbound pending
    /// rows. Freshness fence only — never the actuation target.
    pub sid: u64,
    pub current: bool,
    /// True when `current` comes from the proven detached fullscreen home
    /// (see [`DetachedIndicatorCurrent`]), never from a pager Desktop
    /// current row. Display-only: it never claims the covered Desktop is
    /// physically current and never changes the click target (the bound
    /// Desktop SID stays the freshness anchor). Lives in the render model
    /// so evidence can distinguish a detached-backed highlight from a
    /// Desktop one even when both paint the same ordinal.
    pub detached_current: bool,
    pub occupancy: SpaceOccupancy,
    pub selectable: bool,
    /// Deterministic representative bundle ID for the icons flag (`None`
    /// without a member to name). Never logged.
    pub representative: Option<String>,
    /// Core identity for core-order rows (`None` for legacy native-order
    /// rows, which keep the positional select path).
    pub core: Option<CoreRowTarget>,
    /// Exact unhomed fullscreen slot this row presents (`None` for every
    /// Desktop/workspace row). The slot is output-local, carries no
    /// ordinal, and never names a Desktop: its click authorizes the exact
    /// core surface and selects that native fullscreen Space without a
    /// logical select or focus.
    pub fullscreen: Option<FullscreenSlotTarget>,
}

/// Plain render provenance for detached fullscreen slots: the exact core
/// generation, state revision, and observation sequence of the reply the
/// slot was rendered from. Captured from that same reply (never re-read
/// at click time) and carried verbatim on the click's ordinary
/// `SelectDetached` command; the core revalidates freshness at execution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FullscreenRenderStamp {
    pub generation: String,
    pub revision: u64,
    pub observation_seq: u64,
}

/// Immutable physical identity for one rendered unhomed fullscreen slot:
/// the core output, the exact detached surface id, and the native
/// fullscreen Space SID the slot was placed for. Plain data; the drain
/// revalidates all of it against the fresh live row before submitting the
/// ordinary detached command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullscreenSlotTarget {
    pub output: String,
    pub surface: String,
    pub sid: u64,
    /// Exact accepted reply this slot was rendered from. Part of the
    /// target equality so a later accepted reply with the same
    /// output/surface/SID still refreshes the render binding (and advances
    /// the UI generation): a click always names the stamp it showed,
    /// never the newest stamp read at drain time.
    pub stamp: FullscreenRenderStamp,
}

/// Immutable core identity for one core-order indicator row, captured at
/// render time: the core output plus the stable core logical workspace id
/// plus the explicit native binding (`None` exactly when the applied
/// reply leaves the logical unbound) plus whether the applied reply
/// explicitly designates the row as the trailing spare. Plain data;
/// the drain revalidates all of it against the coherent latest reply
/// (same UI generation, core generation, topology, and matching
/// id/binding/designation) before submitting the exact-id select.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreRowTarget {
    pub output: String,
    pub workspace: String,
    pub native_binding: Option<String>,
    pub spare: bool,
}

/// One proven detached-fullscreen highlight source for the menu-bar
/// indicator: the exact detached surface showing on one output plus the
/// unique retained logical workspace home of its grounded member.
///
/// This is display evidence only. It never marks the covered Desktop row
/// physically current, never becomes a click target (the row keeps its
/// bound Desktop SID as the freshness anchor and the existing
/// `IndicatorSelectWorkspace` exact-id route as the action), and never
/// adds a Space to the ring. Produced by
/// [`detached_indicator_currents`] from one coherent accepted observation
/// and the applied reply published for it, then consumed only when the
/// fresh live row still reads exactly this output's `sid` as detached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetachedIndicatorCurrent {
    pub output: String,
    pub sid: u64,
    pub workspace: String,
}

/// Change-only developer trace of the detached-highlight proof gate: a
/// live detached row that yields no highlight names the first evidence leg
/// that withheld it. Gated by the existing opt-in cause diagnostic
/// (`TILER_MACOS_STAGE_TIMING=1`); disabled costs one cached flag load.
/// Only the output key, a numeric SID, and a fixed token are printed (never
/// titles, content, or input facts), and only distinct decisions are
/// remembered, so the trace stays bounded.
static DETACHED_GATE_LAST: std::sync::Mutex<Vec<(String, u64, &'static str)>> =
    std::sync::Mutex::new(Vec::new());

/// Last projected decision per output, separate from the apply-gate cache.
/// Entry and Return can repeat an identical refusal after Away; recording
/// transitions instead of all seen reasons keeps that recurrence visible.
static DETACHED_PROJECTION_LAST: std::sync::Mutex<Vec<(String, u64, &'static str)>> =
    std::sync::Mutex::new(Vec::new());

fn note_detached_gate(output: &str, sid: u64, reason: &'static str) {
    if !crate::diag_cause::enabled() {
        return;
    }
    let mut last = DETACHED_GATE_LAST
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if last
        .iter()
        .any(|row| row.0 == output && row.1 == sid && row.2 == reason)
    {
        return;
    }
    if last.len() >= 8 {
        last.remove(0);
    }
    last.push((output.to_owned(), sid, reason));
    eprintln!("tiler-macos dev detached-proof output={output} sid={sid} reason={reason}");
}

fn note_projection_gate(output: &str, sid: u64, reason: &'static str) {
    if !crate::diag_cause::enabled() {
        return;
    }
    let mut last = DETACHED_PROJECTION_LAST
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if let Some(entry) = last.iter_mut().find(|entry| entry.0 == output) {
        if (entry.1, entry.2) == (sid, reason) {
            return;
        }
        (entry.1, entry.2) = (sid, reason);
    } else {
        if last.len() >= 32 {
            last.remove(0);
        }
        last.push((output.to_owned(), sid, reason));
    }
    eprintln!(
        "tiler-macos dev detached-projection stamp_us={} output={output} sid={sid} reason={reason}",
        crate::stage_timing::now_us()
    );
}

fn clear_detached_gate(output: &str, sid: u64) {
    if !crate::diag_cause::enabled() {
        return;
    }
    let mut last = DETACHED_GATE_LAST
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    last.retain(|row| !(row.0 == output && row.1 == sid));
}

/// Resolve the indicator's detached-fullscreen highlights from one
/// coherent accepted observation (`native`) and the applied reply published
/// for it (`windows`). A row is produced only when:
///
/// - the observation names one readable detached physical current for an
///   output (`current_known`, no `current_native`, exact
///   `detached_current`, owned by that output) whose surface id carries a
///   numeric SID;
/// - at least one accepted window fact names that exact surface on that
///   output (`detached_surface`, grounded output); and
/// - every such fact the reply publishes a homed `WindowDesire` for names
///   the SAME non-empty logical workspace on the same output.
///
/// Members with no reply row (born fullscreen, unhomed, or held without a
/// published home) are skipped exactly like the core's unique-home rule;
/// several distinct homes, a contradictory Desktop current, an invalid
/// surface id, or conflicting observation rows for one output produce
/// nothing for that output. The caller must still match the fresh live
/// detached SID before using a row: a proof from an older reply never
/// highlights a moved surface.
#[must_use]
pub fn detached_indicator_currents(
    native: &[tiler_core::world_report::NativeObservation],
    facts: &[tiler_core::world_report::WindowFact],
    windows: &[tiler_core::world_report::WindowDesire],
) -> Vec<DetachedIndicatorCurrent> {
    let mut out = Vec::new();
    for row in native {
        let Some(surface) = row.detached_current.as_ref() else {
            // Ordinary Desktop rows carry no detached surface: no trace.
            continue;
        };
        let output = surface.output.0.as_str();
        let sid = crate::runtime_types::detached_sid(surface);
        if !row.current_known || row.current_native.is_some() {
            // The surface disagrees with this row's current legs; the row
            // contract itself is broken, so nothing can be proven from it.
            note_detached_gate(output, sid.unwrap_or(0), "incoherent-current");
            continue;
        }
        let Some(sid) = sid else {
            note_detached_gate(output, 0, "invalid-surface");
            continue;
        };
        if surface.output != row.output
            || native
                .iter()
                .filter(|peer| peer.output == row.output)
                .nth(1)
                .is_some()
        {
            note_detached_gate(output, sid, "ambiguous-native-row");
            continue;
        }
        let mut home: Option<&str> = None;
        let mut ambiguous = false;
        // Split the failure legs: no accepted fact even names the surface
        // (`no-surface-fact`) versus a fact names it but its output,
        // fullscreen, or native-workspace shape disagrees
        // (`invalid-member-fact`).
        let mut surface_fact = false;
        let mut member_fact = false;
        for fact in facts {
            if fact.detached_surface.as_ref() != Some(surface) {
                continue;
            }
            surface_fact = true;
            if fact.output.as_ref() != Some(&surface.output)
                || fact.fullscreen != Some(true)
                || fact.native_workspace != tiler_core::world_report::NativeWorkspaceFact::Null
            {
                continue;
            }
            member_fact = true;
            let Some(desire) = windows.iter().find(|desire| desire.lifetime == fact.window) else {
                continue;
            };
            if desire.output != surface.output || desire.workspace.is_empty() {
                continue;
            }
            match home {
                None => home = Some(desire.workspace.as_str()),
                Some(existing) if existing == desire.workspace => {}
                Some(_) => {
                    ambiguous = true;
                    break;
                }
            }
        }
        if ambiguous {
            note_detached_gate(output, sid, "ambiguous-home");
        } else if let Some(home) = home {
            clear_detached_gate(output, sid);
            out.push(DetachedIndicatorCurrent {
                output: output.to_owned(),
                sid,
                workspace: home.to_owned(),
            });
        } else if !surface_fact {
            // The detached roster/report evidence never reached this reply.
            note_detached_gate(output, sid, "no-surface-fact");
        } else if !member_fact {
            note_detached_gate(output, sid, "invalid-member-fact");
        } else {
            // A valid member fact is here but the reply publishes no
            // unique homed desire for its lifetime (unhomed, empty, or
            // wrong output).
            note_detached_gate(output, sid, "no-desire");
        }
    }
    out
}

/// The cached view-model the main thread applies change-only to the native
/// status item. `visible == false` means no status item (off mode or a
/// refused multi-display/zero-display topology) with the explicit reason in
/// `hidden_reason`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndicatorProjection {
    pub visible: bool,
    pub hidden_reason: Option<String>,
    /// Status item title: the current Space's plain ordinal when exactly
    /// one group renders; empty for several groups (each row carries its
    /// own group ordinal instead, and no single ordinal names the item).
    pub title: String,
    pub rows: Vec<IndicatorRow>,
    /// The current workspace's retained planner mode from the coherent
    /// applied reply. `None` means unproven (legacy native-order
    /// projection, hidden projection, or no matching desire row) and is
    /// never guessed: the menu toggle disables itself instead of offering
    /// a mode the reply does not name.
    pub tiling: Option<tiler_core::world_report::TilingMode>,
    /// Menu-only output geometry facts from the same projection cycle's
    /// display snapshot, in rendered-group order. The shared menu sorts known-origin
    /// groups by position and unknown-origin groups by key, so these
    /// facts ride the projection itself: the change-only driver
    /// compares whole projections, hence any origin/primary change
    /// (display moved, stacked, or primary changed) rebuilds the menu
    /// even when every row is otherwise identical. Empty for
    /// single-display (one group needs no ordering), legacy, hidden,
    /// and diagnostic projections that carry no snapshot facts.
    /// Never read by the strip glyphs or click identity.
    pub menu_outputs: Vec<IndicatorMenuOutput>,
}

/// One output group's menu geometry facts: the stable output `key`
/// plus its top-down origin and primary verdict for core group
/// ordering. Carried on [`IndicatorProjection::menu_outputs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndicatorMenuOutput {
    pub key: String,
    pub origin: Option<(i32, i32)>,
    pub primary: bool,
}

/// Exact `i32` for a finite integral `f64` inside the `i32` range,
/// else `None` - never truncated or rounded.
fn exact_i32(value: f64) -> Option<i32> {
    if value.is_finite()
        && value.fract() == 0.0
        && (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&value)
    {
        Some(value as i32)
    } else {
        None
    }
}

/// Menu geometry facts for one display from the same cycle's AppKit
/// snapshot. Frame y is a bottom-left origin growing up, so ordering
/// compares top-lefts via the established
/// [`crate::topology::appkit_to_cg_y`] conversion
/// (`primary_h - (frame.y + frame.h)`; callers pass the snapshot's
/// primary height, or a common `0.0` datum when none is known -
/// enough for ordering either way), exact-checked after conversion
/// so an overflow is unknown rather than clamped. `primary` is the
/// established topology fact (frame origin exactly `(0, 0)`). A
/// non-finite, fractional, or out-of-range coordinate reports
/// `origin: None` (unknown-origin group, ordered by key) - never a
/// truncated fact.
#[must_use]
fn menu_output_for_display(
    key: &str,
    display: &crate::ffi::NsDisplay,
    primary_h: f64,
) -> IndicatorMenuOutput {
    let top_y = crate::topology::appkit_to_cg_y(display.frame.y, display.frame.h, primary_h);
    let origin = match (exact_i32(display.frame.x), top_y.and_then(exact_i32)) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => None,
    };
    IndicatorMenuOutput {
        key: key.to_owned(),
        origin,
        primary: display.frame.x == 0.0 && display.frame.y == 0.0,
    }
}

/// The detached-fullscreen evidence admitted for one output's pager
/// screen in the current projection frame.
///
/// `Unhomed` is a valid detached currency with no unique in-ring retained
/// home (the member was born fullscreen, is unhomed, or its Home left the
/// ring): the covered Desktop is not physically current, but the display's
/// live bound Desktop rows remain ordinary selectable rows with no current
/// row, no tiling state, and no armed spare. `Current` mode hides that
/// group until a Home is proven. An incoherent live pair (zero/moved SID,
/// surface still in the user ring) never reaches here: that group
/// safe-hides as stale evidence.
#[derive(Debug, Clone, Copy)]
enum DetachedScreen<'a> {
    /// No valid detached currency on this output: ordinary Desktop current.
    Desktop,
    /// Valid detached currency plus this reply's unique in-ring Home.
    Homed(&'a DetachedIndicatorCurrent),
    /// Valid detached currency without a unique in-ring Home.
    Unhomed,
}

/// Project one indicator frame. `spaces` is the display's native-order user
/// Space row (existing Spaces only, trailing included, never invented);
/// `current` is its current Space. Order is preserved exactly, never sorted
/// and never current-first. Returns `Err` only when the row/current identity
/// is unprovable (empty, zero, duplicate, or current outside the row —
/// the [`crate::workspace_select::SelectionSnapshot`] rule); a non-single
/// display row or `Off` mode projects hidden with an explicit reason instead
/// of guessing.
pub fn project_indicator(
    spaces: &[u64],
    current: u64,
    display_count: usize,
    mode: IndicatorMode,
    occupancy: &dyn Fn(u64) -> SpaceOccupancy,
    representative: &dyn Fn(u64) -> Option<String>,
) -> Result<IndicatorProjection, String> {
    if spaces.is_empty() || spaces.contains(&0) || !spaces.contains(&current) || {
        let mut seen = std::collections::BTreeSet::new();
        spaces.iter().any(|s| !seen.insert(s))
    } {
        return Err("workspace row/current identity unprovable".to_owned());
    }
    if mode == IndicatorMode::Off {
        return Ok(IndicatorProjection {
            visible: false,
            hidden_reason: Some("disabled by configuration".to_owned()),
            title: String::new(),
            rows: Vec::new(),
            tiling: None,
            menu_outputs: Vec::new(),
        });
    }
    if display_count != 1 {
        return Ok(IndicatorProjection {
            visible: false,
            hidden_reason: Some(format!(
                "expected exactly one native display, found {display_count}; refusing ambiguous attribution"
            )),
            title: String::new(),
            rows: Vec::new(),
            tiling: None,
            menu_outputs: Vec::new(),
        });
    }
    let current_position = spaces
        .iter()
        .position(|s| *s == current)
        .expect("validated current member")
        + 1;
    let mut rows = Vec::with_capacity(spaces.len());
    for (index, sid) in spaces.iter().enumerate() {
        let position = index + 1;
        if mode == IndicatorMode::Current && *sid != current {
            continue;
        }
        rows.push(IndicatorRow {
            position,
            ordinal: position,
            sid: *sid,
            current: *sid == current,
            detached_current: false,
            occupancy: occupancy(*sid),
            // The armed select range is `1..=9` (see
            // `is_armed_select`): further ordinals are shown, never
            // dispatched — clicking one refuses with an explicit reason
            // instead of selecting the wrong Space.
            selectable: position <= 9,
            representative: representative(*sid),
            core: None,
            fullscreen: None,
        });
    }
    Ok(IndicatorProjection {
        visible: true,
        hidden_reason: None,
        title: current_position.to_string(),
        rows,
        // Native-order rows carry no core reply: the retained planner
        // mode is unproven here, never inferred from the native order.
        tiling: None,
        menu_outputs: Vec::new(),
    })
}

// -- Core-order projection (DIRECT CORE ROW projection) ---------------------

/// One live-proven unhomed fullscreen slot placement for a projection
/// frame. `native_index` is the slot's absolute position in this output's
/// full native Space row; that order alone decides slot order, so adjacent
/// slots never reverse even when their numeric SIDs are inverted. The
/// merge places the slot before every core row whose bound Space is later
/// in the native row, preserving existing row order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FullscreenPlacement {
    surface: String,
    sid: u64,
    current: bool,
    native_index: usize,
    stamp: FullscreenRenderStamp,
}

/// Exact live placements for one output from the reply's pager detached
/// slots. Every slot must still name exactly one native Fullscreen Space
/// in this output's fresh full row and must not appear in the
/// user-Desktop row; anything else is dropped (an exited or retyped
/// surface disappears instead of leaving a stale slot). `current` keeps
/// the core decision and only admits the live detached-current fence.
fn fullscreen_placements(
    slots: &[tiler_core::world_presentation::PagerDetachedSlot],
    output: &str,
    stamp: &FullscreenRenderStamp,
    full_spaces: &[u64],
    user_spaces: &[u64],
    live_detached: Option<u64>,
    space_type: &dyn Fn(u64) -> Option<crate::ffi::SlsSpaceType>,
) -> Vec<FullscreenPlacement> {
    let mut seen = std::collections::BTreeSet::new();
    let mut placements = Vec::new();
    for slot in slots {
        if slot.surface.output.0 != output {
            continue;
        }
        let Some(sid) = crate::runtime_types::detached_sid(&slot.surface) else {
            continue;
        };
        if !seen.insert(sid) || user_spaces.contains(&sid) {
            continue;
        }
        if full_spaces.iter().filter(|space| **space == sid).count() != 1
            || space_type(sid) != Some(crate::ffi::SlsSpaceType::Fullscreen)
        {
            continue;
        }
        let Some(index) = full_spaces.iter().position(|space| *space == sid) else {
            continue;
        };
        placements.push(FullscreenPlacement {
            surface: slot.surface.surface.as_str().to_owned(),
            sid,
            current: slot.current && live_detached == Some(sid),
            native_index: index,
            stamp: stamp.clone(),
        });
    }
    placements.sort_by_key(|placement| placement.native_index);
    placements
}

/// The absolute native full-row index one core row is bound to (`None` for
/// fullscreen rows, unbound spares, and unparsable bindings). Used only to
/// interleave fullscreen slots without reordering the existing rows.
fn core_row_native_index(
    row: &IndicatorRow,
    full_spaces: &[u64],
    user_spaces: &[u64],
) -> Option<usize> {
    let core = row.core.as_ref()?;
    let sid = core
        .native_binding
        .as_deref()
        .and_then(crate::workspace_select::parse_native_binding)?;
    let index = full_spaces.iter().position(|space| *space == sid)?;
    // The binding must still be a user Desktop on this output; a fullscreen
    // or foreign SID never anchors placement.
    user_spaces.contains(&sid).then_some(index)
}

/// Insert one output's fullscreen slot rows into its already live-filtered
/// core rows at their native positions. Existing row order is preserved;
/// a slot is placed before every core row whose bound user Space comes
/// later in the native row. Render slots are reassigned by the caller.
fn merge_fullscreen_rows(
    rows: &mut Vec<IndicatorRow>,
    output: &str,
    placements: &[FullscreenPlacement],
    full_spaces: &[u64],
    user_spaces: &[u64],
    mode: IndicatorMode,
) {
    let mut inserted = 0usize;
    for placement in placements {
        if mode == IndicatorMode::Current && !placement.current {
            continue;
        }
        // Count only core rows that belong before this absolute native
        // position, then step over every slot already inserted (all of
        // them have an equal-or-earlier native index). Inserting a later
        // slot at the same core count would otherwise reverse adjacent
        // slots whose numeric SIDs are inverted relative to native order.
        let core_before = rows
            .iter()
            .filter(|row| row.fullscreen.is_none())
            .filter(|row| {
                core_row_native_index(row, full_spaces, user_spaces)
                    .is_some_and(|index| index < placement.native_index)
            })
            .count();
        let insert_at = core_before + inserted;
        rows.insert(
            insert_at,
            IndicatorRow {
                position: 0,
                ordinal: 0,
                sid: placement.sid,
                current: placement.current,
                detached_current: false,
                occupancy: SpaceOccupancy::Occupied,
                // Current slots stay selectable, exactly like a current
                // Desktop row: the render keeps full contrast and truthful
                // copy, and the drain submits the verified click through
                // the ordinary detached command, which the core settles
                // as redundant for the surface already current.
                selectable: true,
                representative: None,
                core: None,
                fullscreen: Some(FullscreenSlotTarget {
                    output: output.to_owned(),
                    surface: placement.surface.clone(),
                    sid: placement.sid,
                    stamp: placement.stamp.clone(),
                }),
            },
        );
        inserted += 1;
    }
}

/// Project one indicator frame in CORE order: every pager workspace row
/// of the single applied-reply screen in core order using core
/// ids/ordinals/current/occupied. Binding-map absence is NOT unbound
/// proof: only an explicit `trailing` designation on BOTH the pager row
/// and its matching desire row plus an explicit `None` native binding
/// names the spare. A non-tail `None` binding is never a spare and, with
/// no live native Space to prove it, never renders as a phantom number.
/// A bound trailing row is ordinary (selectable like any bound row). The
/// live native row is authoritative for which bound rows still exist: a
/// retained core binding alone does not prove its native Space is still
/// here, so a vanished or rehomed binding is dropped instead of rendering
/// an Unknown placeholder. The single-display and mode gates match
/// [`project_indicator`]; pager screens empty/missing or not exactly one
/// screen projects hidden with an explicit reason. Several displays are
/// never guessed here: the grouped path
/// ([`project_grouped_core_indicator`]) attributes each output's rows by
/// exact key. No
/// occupancy-driven `+` slot is ever invented here: the spare comes only
/// from the explicit core designation above.
///
/// Arguments: `screens` is the applied reply presentation pager content;
/// `desires` the same reply's workspace desires; `native` the fresh live
/// native row for this single output (its last SID anchors the spare and
/// its Space inventory proves or drops every bound row) — never an
/// actuation target; `occupancy`/`representative` resolve over bound
/// native SIDs (unbound rows read `Unknown` with no representative);
/// `detached` carries the reply's proven detached-fullscreen homes.
///
/// When the fresh live row reads the display's detached fullscreen surface
/// as current, the pager deliberately carries no Desktop current row (the
/// covered Desktop is not physically current). The only highlight admitted
/// then is the unique retained home whose `sid` matches that exact live
/// detached surface and whose id is a row of this screen; it is marked
/// [`IndicatorRow::detached_current`] and never claims Desktop currency.
/// A coherent detached live row with no matching/unique in-ring home is
/// still valid currency in `All`: its live bound Desktop rows stay
/// selectable with no current row, no tiling state, and no armed spare;
/// `Current` mode hides that group until a home is proven. An incoherent
/// live pair (zero/moved SID, surface still in the user ring) safe-hides
/// instead of painting a stale highlight. Desktop-only callers pass an
/// empty `detached` slice.
#[allow(clippy::too_many_arguments)]
pub fn project_core_indicator(
    screens: &[tiler_core::world_presentation::PagerScreen],
    desires: &[tiler_core::world_report::WorkspaceDesire],
    display_count: usize,
    mode: IndicatorMode,
    occupancy: &dyn Fn(u64) -> SpaceOccupancy,
    representative: &dyn Fn(u64) -> Option<String>,
    native: &crate::workspace_select::SelectionSnapshot,
    detached: &[DetachedIndicatorCurrent],
) -> Result<IndicatorProjection, String> {
    project_core_indicator_with_unhomed(
        screens,
        desires,
        display_count,
        mode,
        occupancy,
        representative,
        native,
        detached,
        &native.spaces,
        &FullscreenRenderStamp::default(),
        &|_| None,
    )
}

/// [`project_core_indicator`] plus the reply's pager detached slots
/// (carried on each screen) bound to `stamp` — the exact generation,
/// revision, and observation of the same reply — and the clicked
/// output's fresh full native Space row (user and fullscreen Spaces in
/// native order). Slots are placed at their native position among the
/// user Spaces; `space_type` is the same read's typed classification, so
/// an exited or retyped surface is dropped instead of painting a stale
/// slot. The plain entry point above delegates here with an empty stamp.
#[allow(clippy::too_many_arguments)]
pub fn project_core_indicator_with_unhomed(
    screens: &[tiler_core::world_presentation::PagerScreen],
    desires: &[tiler_core::world_report::WorkspaceDesire],
    display_count: usize,
    mode: IndicatorMode,
    occupancy: &dyn Fn(u64) -> SpaceOccupancy,
    representative: &dyn Fn(u64) -> Option<String>,
    native: &crate::workspace_select::SelectionSnapshot,
    detached: &[DetachedIndicatorCurrent],
    full_spaces: &[u64],
    stamp: &FullscreenRenderStamp,
    space_type: &dyn Fn(u64) -> Option<crate::ffi::SlsSpaceType>,
) -> Result<IndicatorProjection, String> {
    if mode == IndicatorMode::Off {
        return Ok(IndicatorProjection {
            visible: false,
            hidden_reason: Some("disabled by configuration".to_owned()),
            title: String::new(),
            rows: Vec::new(),
            tiling: None,
            menu_outputs: Vec::new(),
        });
    }
    if display_count != 1 {
        return Ok(IndicatorProjection {
            visible: false,
            hidden_reason: Some(format!(
                "expected exactly one native display, found {display_count}; refusing ambiguous attribution"
            )),
            title: String::new(),
            rows: Vec::new(),
            tiling: None,
            menu_outputs: Vec::new(),
        });
    }
    if screens.len() != 1 {
        return Ok(IndicatorProjection {
            visible: false,
            hidden_reason: Some(format!(
                "expected exactly one core pager screen, found {}; refusing ambiguous attribution",
                screens.len()
            )),
            title: String::new(),
            rows: Vec::new(),
            tiling: None,
            menu_outputs: Vec::new(),
        });
    }
    let screen = &screens[0];
    if screen.workspaces.is_empty() {
        return Ok(IndicatorProjection {
            visible: false,
            hidden_reason: Some("core pager screen carries no workspaces".to_owned()),
            title: String::new(),
            rows: Vec::new(),
            tiling: None,
            menu_outputs: Vec::new(),
        });
    }
    // The exact live detached surface plus the coherent reply's unique
    // retained home for it: the only pair admitted to highlight while a
    // fullscreen Space covers this display. A coherent live detached pair
    // without that Home is still real detached currency: the covered
    // Desktop is not painted current, but its live bound rows stay
    // selectable and the unproven highlight is withheld. An incoherent
    // live pair (or a live Desktop/detached contradiction) safe-hides:
    // never paint a Desktop as current on weaker evidence.
    let detached_state = if let Some(sid) = native.detached {
        let coherent = sid != 0 && native.current == sid && !native.spaces.contains(&sid);
        let home = coherent
            .then(|| {
                detached
                    .iter()
                    .find(|home| home.output == screen.output && home.sid == sid)
            })
            .flatten()
            .filter(|home| screen.workspaces.iter().any(|row| row.id == home.workspace));
        match (coherent, home) {
            (true, Some(home)) => DetachedScreen::Homed(home),
            (true, None) => {
                note_projection_gate(
                    screen.output.as_str(),
                    sid,
                    "projection-single-detached-unhomed",
                );
                // `Current` keeps at most one current row per independently
                // proven display: an unhomed group may now earn that row
                // from a current core slot. The row merge below hides the
                // group when no current placement survives.
                DetachedScreen::Unhomed
            }
            (false, _) => {
                note_projection_gate(
                    screen.output.as_str(),
                    sid,
                    "projection-single-detached-unproven",
                );
                return Ok(IndicatorProjection {
                    visible: false,
                    hidden_reason: Some(format!(
                        "detached fullscreen current on output {} has no unique retained workspace row; refusing an unprovable highlight",
                        screen.output
                    )),
                    title: String::new(),
                    rows: Vec::new(),
                    tiling: None,
                    menu_outputs: Vec::new(),
                });
            }
        }
    } else {
        DetachedScreen::Desktop
    };
    let native_last = native.spaces.last().copied().unwrap_or(0);
    let CoreScreenRows {
        mut rows,
        current_ordinal,
        tiling,
    } = project_core_screen_rows(
        screen,
        desires,
        mode,
        occupancy,
        representative,
        native_last,
        detached_state,
    )?;
    // The live row decides which retained core identities still name a
    // native Space: drop vanished/rehomed bindings and orphan unbound
    // non-spares (the explicit spare alone survives unbound). Renumber the
    // render slots so the painted columns stay contiguous; the displayed
    // ordinals stay core truth.
    let mut current_live = false;
    rows.retain(|row| {
        let live = core_row_is_live(row, &|sid: u64| native.spaces.contains(&sid));
        if live && row.current {
            current_live = true;
        }
        live
    });
    let placements = fullscreen_placements(
        &screen.detached,
        &screen.output,
        stamp,
        full_spaces,
        &native.spaces,
        native.detached,
        space_type,
    );
    merge_fullscreen_rows(
        &mut rows,
        &screen.output,
        &placements,
        full_spaces,
        &native.spaces,
        mode,
    );
    if rows.is_empty() {
        if let Some(sid) = native.detached {
            note_projection_gate(&screen.output, sid, "projection-no-live-bindings");
        }
        return Ok(IndicatorProjection {
            visible: false,
            hidden_reason: Some(
                "no live native Space backs any retained core pager row; refusing phantom rows"
                    .to_owned(),
            ),
            title: String::new(),
            rows: Vec::new(),
            tiling: None,
            menu_outputs: Vec::new(),
        });
    }
    // A valid unhomed detached group has no Desktop current by
    // construction; every other state still requires the core current to
    // be live. In `Current` mode an unhomed group survives only when a
    // current fullscreen slot row supplies the one current row.
    if !current_live && !matches!(detached_state, DetachedScreen::Unhomed) {
        if let Some(sid) = native.detached {
            note_projection_gate(&screen.output, sid, "projection-stale-current");
        }
        return Ok(IndicatorProjection {
            visible: false,
            hidden_reason: Some(
                "core current workspace is not backed by the live native Space row; refusing stale highlight"
                    .to_owned(),
            ),
            title: String::new(),
            rows: Vec::new(),
            tiling: None,
            menu_outputs: Vec::new(),
        });
    }
    if mode == IndicatorMode::Current
        && matches!(detached_state, DetachedScreen::Unhomed)
        && !rows.iter().any(|row| row.current)
    {
        if let Some(sid) = native.detached {
            note_projection_gate(&screen.output, sid, "projection-current-no-slot");
        }
        return Ok(IndicatorProjection {
            visible: false,
            hidden_reason: Some(format!(
                "detached fullscreen current on output {} has no current fullscreen slot; refusing an unprovable highlight",
                screen.output
            )),
            title: String::new(),
            rows: Vec::new(),
            tiling: None,
            menu_outputs: Vec::new(),
        });
    }
    for (index, row) in rows.iter_mut().enumerate() {
        row.position = index + 1;
    }
    let (sid, reason) = match detached_state {
        DetachedScreen::Homed(_) => (native.detached.unwrap_or(0), "projection-rendered-detached"),
        DetachedScreen::Unhomed => (
            native.detached.unwrap_or(0),
            "projection-rendered-detached-unhomed",
        ),
        DetachedScreen::Desktop => (0, "projection-rendered-desktop"),
    };
    note_projection_gate(&screen.output, sid, reason);
    Ok(IndicatorProjection {
        visible: true,
        hidden_reason: None,
        title: current_ordinal.map_or_else(String::new, |ordinal| ordinal.to_string()),
        rows,
        tiling,
        menu_outputs: Vec::new(),
    })
}

struct CoreScreenRows {
    rows: Vec<IndicatorRow>,
    current_ordinal: Option<usize>,
    tiling: Option<tiler_core::world_report::TilingMode>,
}

/// Shared per-screen core row builder: one applied-reply pager screen's
/// workspaces in core order with core ids/ordinals/current/occupied. Rows
/// carry `position == ordinal` here; a grouped caller reassigns the global
/// render slots after concatenation. The single-screen
/// [`project_core_indicator`] and the multi-display
/// [`project_grouped_core_indicator`] share this builder, so occupancy,
/// spare designation, pending-row disabling, and the armed range can never
/// drift between the single- and multi-display paths.
///
/// Returns the rows, the current row's 1-based ordinal (`None` for a
/// valid unhomed detached group, which has no current row), and the
/// retained planner mode of the CURRENT workspace (`None` when the reply
/// does not name it — never guessed). `detached` is the caller-classified
/// detached evidence for this exact screen: [`DetachedScreen::Homed`] must
/// carry NO Desktop current (the core deliberately leaves it unmarked
/// under a detached surface) and that home row becomes the current row
/// marked [`IndicatorRow::detached_current`]; [`DetachedScreen::Unhomed`]
/// renders the same no-Desktop-current rows with no highlight, no tiling
/// state, and no armed spare.
fn project_core_screen_rows(
    screen: &tiler_core::world_presentation::PagerScreen,
    desires: &[tiler_core::world_report::WorkspaceDesire],
    mode: IndicatorMode,
    occupancy: &dyn Fn(u64) -> SpaceOccupancy,
    representative: &dyn Fn(u64) -> Option<String>,
    native_last: u64,
    detached: DetachedScreen<'_>,
) -> Result<CoreScreenRows, String> {
    let mut seen = std::collections::BTreeSet::new();
    for workspace in &screen.workspaces {
        if workspace.ordinal == 0 || !seen.insert(workspace.ordinal) {
            return Err(format!(
                "workspace row/core ordinal identity unprovable for output {}",
                screen.output
            ));
        }
    }
    let current_workspace = match detached {
        DetachedScreen::Homed(home) => {
            if screen.workspaces.iter().any(|row| row.current) {
                return Err(format!(
                    "detached fullscreen current on output {} contradicts a pager Desktop current; refusing an ambiguous highlight",
                    screen.output
                ));
            }
            Some(
                screen
                    .workspaces
                    .iter()
                    .find(|row| row.id == home.workspace)
                    .ok_or_else(|| {
                        format!(
                            "detached fullscreen current on output {} names no pager workspace row; refusing an unprovable highlight",
                            screen.output
                        )
                    })?,
            )
        }
        DetachedScreen::Unhomed => {
            // A Desktop current under a valid detached surface is a
            // contradiction; without one the group renders no highlight.
            if screen.workspaces.iter().any(|row| row.current) {
                return Err(format!(
                    "detached fullscreen current on output {} contradicts a pager Desktop current; refusing an ambiguous highlight",
                    screen.output
                ));
            }
            None
        }
        DetachedScreen::Desktop => Some(
            screen
                .workspaces
                .iter()
                .find(|row| row.current)
                .ok_or_else(|| {
                    format!(
                        "workspace row/current identity unprovable for output {}",
                        screen.output
                    )
                })?,
        ),
    };
    let current_ordinal = current_workspace
        .map(|workspace| {
            usize::try_from(workspace.ordinal)
                .map_err(|_| "workspace row/core ordinal identity unprovable".to_owned())
        })
        .transpose()?;
    let mut rows = Vec::with_capacity(screen.workspaces.len());
    for workspace in &screen.workspaces {
        let ordinal = usize::try_from(workspace.ordinal)
            .map_err(|_| "workspace row/core ordinal identity unprovable".to_owned())?;
        // Explicit spare rule: BOTH the pager row and its matching desire
        // row designate trailing AND the desire binding is explicitly
        // `None`. A binding-map absence alone (no desire row, or a
        // non-trailing desire) is never a spare.
        let desire = desires
            .iter()
            .find(|row| row.output.0 == screen.output && row.id == workspace.id);
        let spare = workspace.trailing
            && desire.is_some_and(|row| row.trailing && row.native_binding.is_none());
        let bound_sid = desire
            .and_then(|row| row.native_binding.as_deref())
            .and_then(crate::workspace_select::parse_native_binding);
        // A `Some` binding that does not parse is unproven: treat the row
        // as unbound pending (never guess a desktop from a malformed
        // binding).
        let bound = bound_sid.is_some();
        let detached_current =
            matches!(detached, DetachedScreen::Homed(home) if home.workspace == workspace.id);
        let current = workspace.current || detached_current;
        if mode == IndicatorMode::Current && !current && !spare {
            continue;
        }
        // Under a current unhomed fullscreen surface the one `⛶` slot is
        // the group's current row. An unbound trailing spare would render
        // beside it as a disabled `N?`, implying a Desktop slot that does
        // not exist on this display; omit it in `Current` (it stays a
        // designated slot in `All`).
        if mode == IndicatorMode::Current && spare && matches!(detached, DetachedScreen::Unhomed) {
            continue;
        }
        let (anchor, row_occupancy, row_representative) = if bound {
            let sid = bound_sid.unwrap_or(0);
            // Core occupancy is authoritative for core rows: the pager
            // `occupied` fact decides Occupied vs Empty. The host summary
            // only styles Unknown (incomplete/coverage gap) plus the
            // representative, never flips the core ring fact.
            let host = occupancy(sid);
            let core = if workspace.occupied {
                SpaceOccupancy::Occupied
            } else {
                SpaceOccupancy::Empty
            };
            let styled = match host {
                SpaceOccupancy::Unknown => SpaceOccupancy::Unknown,
                _ => core,
            };
            (sid, styled, representative(sid))
        } else if spare {
            (native_last, SpaceOccupancy::Unknown, None)
        } else {
            (0, SpaceOccupancy::Unknown, None)
        };
        rows.push(IndicatorRow {
            position: ordinal,
            ordinal,
            sid: anchor,
            current,
            detached_current,
            occupancy: row_occupancy,
            // Unbound non-spare rows never arm (both projection callers
            // drop them as orphans with no live native Space to prove);
            // ordinals past the armed `1..=9` range stay disabled like
            // native rows. Creation is not offered during detached
            // fullscreen, homed or unhomed: the spare never arms.
            selectable: (bound || (spare && matches!(detached, DetachedScreen::Desktop)))
                && ordinal <= 9,
            representative: row_representative,
            core: Some(CoreRowTarget {
                output: screen.output.clone(),
                workspace: workspace.id.clone(),
                native_binding: desire.and_then(|row| row.native_binding.clone()),
                spare,
            }),
            fullscreen: None,
        });
    }
    Ok(CoreScreenRows {
        rows,
        current_ordinal,
        // The menu toggle renders the retained planner mode of the
        // CURRENT workspace only: a reply without its desire row leaves
        // it unproven (never guessed). A detached-backed or unhomed
        // detached group has no physically current Desktop, so the toggle
        // stays unoffered even when a desire names a mode.
        tiling: match current_workspace {
            Some(current) if matches!(detached, DetachedScreen::Desktop) => desires
                .iter()
                .find(|row| row.output.0 == screen.output && row.id == current.id)
                .map(|row| row.tiling_mode),
            _ => None,
        },
    })
}

/// Whether one projected core row is still proven by the live native row.
/// The explicit unbound spare is the only unbound row that survives (it is
/// a designated core slot, not a native Space); every bound row must name
/// an exact SID the live row proves, and a non-spare row with no parseable
/// binding is an orphan that never renders. Legacy native-order rows
/// (`core == None`) are their own evidence and always survive.
fn core_row_is_live(row: &IndicatorRow, proves_sid: &dyn Fn(u64) -> bool) -> bool {
    let Some(core) = row.core.as_ref() else {
        return true;
    };
    core.spare
        || core
            .native_binding
            .as_deref()
            .and_then(crate::workspace_select::parse_native_binding)
            .is_some_and(proves_sid)
}

/// Whether `sid` appears exactly once across every mapped user row and that
/// occurrence belongs to `row_index`. A bound row whose SID is absent,
/// duplicated, or owned by another display is stale: it must never remain
/// armed after a rehome.
fn sid_uniquely_owned(
    user_rows: &[Option<crate::workspace_select::SelectionSnapshot>],
    row_index: usize,
    sid: u64,
) -> bool {
    let mut found = 0usize;
    for (index, row) in user_rows.iter().enumerate() {
        let Some(row) = row else {
            continue;
        };
        for space in &row.spaces {
            if *space != sid {
                continue;
            }
            if index != row_index {
                return false;
            }
            found += 1;
        }
    }
    found == 1
}

/// Project one INDICATOR frame for several outputs: one shared status item
/// showing every display's pager Spaces in per-output groups, ordered
/// left-to-right by the native display arrangement (global frame x; the
/// primary display wins an equal-x tie; further ties stay deterministic —
/// see [`crate::topology::order_display_indices`]). Each group highlights
/// ITS OWN output's current Space, so several rows can read current at
/// once. Clicks stay exact-id selects on the clicked row's output; there
/// is no pointer or focus inference and no cross-output move here.
///
/// Safety boundaries:
/// - A group renders only when its output-to-Space scope is proven: the
///   pager screen's output key names exactly one native display, that
///   display's UUID names exactly one SLS row, and that row's user-Space
///   read is provable. Any unprovable scope hides THAT group (safe-hide),
///   never a guessed display or row; when no group is provable the whole
///   item hides with an explicit reason.
/// - Core contract failures (duplicate screen outputs, duplicate/missing
///   ordinals, missing current) fail closed for the whole render.
/// - The live native row proves every rendered row: a bound row whose SID
///   vanished or is owned by another output, and an unbound non-spare with
///   no native Space, are dropped instead of painted as unknown numbers.
///   The explicit spare is the sole unbound survivor; a stale current
///   retains only its still-present rows at Unknown.
/// - `screens` is the applied reply's pager content, `desires` the same
///   reply's workspace desires, `rows` the live SLS rows in read order,
///   `user_rows` the same rows resolved through
///   [`crate::workspace_select::user_row_from_rows`] (`None` = unprovable
///   scope). `occupancy`/`representative` resolve over bound native SIDs
///   across every output (unbound rows read `Unknown`).
///
/// The tiling toggle stays single-group only: with several groups, or
/// several native displays attached even when just one group renders
/// provably, there is no unambiguous "current workspace" to toggle, so
/// `tiling` is `None` and the toggle renders disabled instead of inventing
/// a target. Native spare creation likewise stays single-display; grouped
/// multi-display spare rows render disabled.
///
/// `detached` carries the same reply's proven detached-fullscreen homes. A
/// live detached group uses only its exact matching, in-ring home as the
/// highlight; valid detached currency without that home keeps its live
/// bound rows selectable with no current row in `All` (and hides that group
/// alone in `Current`), while an incoherent live pair safe-hides THAT group
/// alone (no Desktop current is invented). Other displays keep their own
/// proven current rows. Desktop-only callers pass an empty slice.
#[allow(clippy::too_many_arguments)]
pub fn project_grouped_core_indicator(
    screens: &[tiler_core::world_presentation::PagerScreen],
    desires: &[tiler_core::world_report::WorkspaceDesire],
    ns: &[crate::ffi::NsDisplay],
    rows: &[crate::ffi::SlsDisplayRow],
    user_rows: &[Option<crate::workspace_select::SelectionSnapshot>],
    mode: IndicatorMode,
    occupancy: &dyn Fn(u64) -> SpaceOccupancy,
    representative: &dyn Fn(u64) -> Option<String>,
    detached: &[DetachedIndicatorCurrent],
) -> Result<IndicatorProjection, String> {
    project_grouped_core_indicator_with_unhomed(
        screens,
        desires,
        ns,
        rows,
        user_rows,
        mode,
        occupancy,
        representative,
        detached,
        &FullscreenRenderStamp::default(),
        &|_| None,
    )
}

/// [`project_grouped_core_indicator`] plus the reply's pager detached
/// slots (carried on each screen) bound to `stamp` and the same read's
/// typed Space classification. Each output's slots are interleaved at
/// their native position in that output's already exact
/// `SlsDisplayRow.spaces` (user and fullscreen Spaces alike); an exited
/// or retyped surface is dropped, never rendered stale. The plain entry
/// point above delegates here with an empty stamp.
#[allow(clippy::too_many_arguments)]
pub fn project_grouped_core_indicator_with_unhomed(
    screens: &[tiler_core::world_presentation::PagerScreen],
    desires: &[tiler_core::world_report::WorkspaceDesire],
    ns: &[crate::ffi::NsDisplay],
    rows: &[crate::ffi::SlsDisplayRow],
    user_rows: &[Option<crate::workspace_select::SelectionSnapshot>],
    mode: IndicatorMode,
    occupancy: &dyn Fn(u64) -> SpaceOccupancy,
    representative: &dyn Fn(u64) -> Option<String>,
    detached: &[DetachedIndicatorCurrent],
    stamp: &FullscreenRenderStamp,
    space_type: &dyn Fn(u64) -> Option<crate::ffi::SlsSpaceType>,
) -> Result<IndicatorProjection, String> {
    let hidden = |reason: String| IndicatorProjection {
        visible: false,
        hidden_reason: Some(reason),
        title: String::new(),
        rows: Vec::new(),
        tiling: None,
        menu_outputs: Vec::new(),
    };
    if mode == IndicatorMode::Off {
        return Ok(hidden("disabled by configuration".to_owned()));
    }
    if screens.is_empty() {
        return Ok(hidden(
            "no coherent core pager reply; refusing native inference".to_owned(),
        ));
    }
    let mut outputs = std::collections::BTreeSet::new();
    for screen in screens {
        if !outputs.insert(screen.output.as_str()) {
            return Err(format!(
                "duplicate core pager screen for output {}; refusing ambiguous attribution",
                screen.output
            ));
        }
    }
    let order = match crate::topology::order_display_indices(ns) {
        Ok(order) => order,
        Err(reason) => return Ok(hidden(reason)),
    };
    let mut projected: Vec<IndicatorRow> = Vec::new();
    let mut menu_outputs: Vec<IndicatorMenuOutput> = Vec::new();
    // Common datum for top-left ordering: the snapshot's primary
    // height when proven, else 0.0 (ordering is datum-invariant).
    let primary_h = crate::topology::primary_height(ns).unwrap_or(0.0);
    let mut groups = 0usize;
    let mut only_group: Option<(usize, Option<tiler_core::world_report::TilingMode>)> = None;
    for index in order {
        let display = &ns[index];
        if display.cg_id == 0 {
            note_projection_gate("-", 0, "projection-no-display-id");
            continue;
        }
        let output = crate::topology::output_key(display.cg_id);
        let Some(uuid) = display.uuid.as_deref() else {
            // Unreadable display identity: this group's output-to-Space
            // scope is unproven, so it safe-hides alone.
            note_projection_gate(&output, 0, "projection-missing-uuid");
            continue;
        };
        let Some(screen) = screens.iter().find(|screen| screen.output == output) else {
            // No core pager content for this display (for example a
            // suspended output): no group is invented.
            note_projection_gate(&output, 0, "projection-no-pager-screen");
            continue;
        };
        if screen.workspaces.is_empty() {
            note_projection_gate(&output, 0, "projection-no-workspaces");
            continue;
        }
        let Ok(row_index) = crate::topology::unique_row_for_display(rows, uuid) else {
            note_projection_gate(&output, 0, "projection-nonunique-native-row");
            continue;
        };
        let Some(row) = rows.get(row_index) else {
            note_projection_gate(&output, 0, "projection-no-native-row");
            continue;
        };
        let Some(user) = user_rows.get(row_index).and_then(Option::as_ref) else {
            note_projection_gate(&output, 0, "projection-no-user-row");
            continue;
        };
        // Exact live detached surface plus this reply's unique in-ring
        // home: the only evidence admitted to highlight a covered Desktop.
        // A coherent live detached pair without that home is still real
        // detached currency: in `All` the group keeps its live bound rows
        // with no current/highlight, and in `Current` the group hides until
        // a home is proven. An incoherent pair safe-hides THIS group; other
        // displays keep their own.
        let live_sid = user.detached.unwrap_or(0);
        let detached_state = match user.detached {
            Some(sid) if sid != 0 && sid == user.current && !user.spaces.contains(&sid) => {
                let home = detached.iter().find(|home| {
                    home.output == output
                        && home.sid == sid
                        && screen.workspaces.iter().any(|row| row.id == home.workspace)
                });
                match home {
                    Some(home) => DetachedScreen::Homed(home),
                    None => {
                        // Keep the existing all-predicate join; these
                        // checks only name which leg of it withheld the
                        // highlight, and only when the diagnostic is
                        // enabled.
                        if crate::diag_cause::enabled() {
                            if !detached.iter().any(|home| home.output == output) {
                                note_projection_gate(
                                    &output,
                                    live_sid,
                                    "projection-no-joined-proof",
                                );
                            } else if !detached
                                .iter()
                                .any(|home| home.output == output && home.sid == sid)
                            {
                                note_projection_gate(
                                    &output,
                                    live_sid,
                                    "projection-proof-sid-mismatch",
                                );
                            } else {
                                note_projection_gate(
                                    &output,
                                    live_sid,
                                    "projection-home-not-in-ring",
                                );
                            }
                        }
                        // `Current` keeps at most one current row per
                        // independently proven display: an unhomed group
                        // may now earn that row from a current core slot.
                        // The merge below hides the group when no current
                        // placement survives.
                        DetachedScreen::Unhomed
                    }
                }
            }
            Some(_) => {
                note_projection_gate(&output, live_sid, "projection-incoherent-detached-current");
                continue;
            }
            // The native row may reach Away before the core reply does.
            // A Desktop live row over a cached pager screen with no current
            // row proves no Desktop currency yet: skip that group alone,
            // regardless of any retained detached proof, and never fail the
            // whole render.
            None if !screen.workspaces.iter().any(|row| row.current) => {
                note_projection_gate(
                    &output,
                    live_sid,
                    "projection-retained-proof-no-desktop-current",
                );
                continue;
            }
            None => DetachedScreen::Desktop,
        };
        // A coherent live detached pair over a cached pager screen that
        // still names a Desktop current is contradictory. Fail closed for
        // THIS group only so the other outputs' proven groups survive (the
        // single-display caller still refuses outright).
        if matches!(
            detached_state,
            DetachedScreen::Homed(_) | DetachedScreen::Unhomed
        ) && screen.workspaces.iter().any(|row| row.current)
        {
            note_projection_gate(
                &output,
                live_sid,
                "projection-detached-desktop-contradiction",
            );
            continue;
        }
        let detached_unhomed = matches!(detached_state, DetachedScreen::Unhomed);
        let native_last = user.spaces.last().copied().unwrap_or(0);
        let CoreScreenRows {
            rows: mut group_rows,
            current_ordinal,
            mut tiling,
        } = project_core_screen_rows(
            screen,
            desires,
            mode,
            occupancy,
            representative,
            native_last,
            detached_state,
        )
        .inspect_err(|_| note_projection_gate(&output, live_sid, "projection-core-row-refused"))?;
        // An empty core row set can still earn a `Current` row from one
        // proved current fullscreen slot: the placement gate below decides
        // whether this group survives, never this pre-merge emptiness.
        // The applied reply is authoritative for the group's identity, but
        // the live native row is authoritative for what is actually here,
        // current and owned. Drop every retained row the live row cannot
        // prove (vanished or rehomed bindings, orphan unbound non-spares):
        // a core identity alone never keeps a phantom number. A stale/held
        // core current must retain the group's still-present rows (at
        // Unknown) while suppressing the stale highlight and every action
        // in that group only.
        let proves = |sid: u64| sid_uniquely_owned(user_rows, row_index, sid);
        let core_current = group_rows
            .iter()
            .find(|row| row.current)
            .and_then(|row| row.core.as_ref())
            .and_then(|core| core.native_binding.as_deref())
            .and_then(crate::workspace_select::parse_native_binding);
        // A detached-backed current is proven by its own bound Desktop row
        // (the live SID/ownership fence), never by equality with the
        // detached surface SID. A valid unhomed detached group carries no
        // current row at all, so it is not a stale core current: its live
        // bound rows stay selectable and only the highlight is withheld.
        let current_stale = !detached_unhomed
            && !core_current.is_some_and(|sid| {
                (matches!(detached_state, DetachedScreen::Homed(_)) || sid == user.current)
                    && proves(sid)
            });
        // Core-owned unhomed slots for this exact output, placed against
        // this output's full native row (user and fullscreen Spaces in
        // native order). An exited surface disappears instead of leaving
        // a stale glyph or click target.
        let placements = fullscreen_placements(
            &screen.detached,
            &output,
            stamp,
            &row.spaces,
            &user.spaces,
            user.detached,
            space_type,
        );
        if current_stale {
            group_rows.retain(|row| core_row_is_live(row, &proves));
            if group_rows.is_empty() && placements.is_empty() {
                note_projection_gate(&output, live_sid, "projection-no-live-bindings");
                // Nothing native-backed survives here: no group, no
                // phantom numbers.
                continue;
            }
            for row in &mut group_rows {
                row.current = false;
                row.detached_current = false;
                row.occupancy = SpaceOccupancy::Unknown;
                row.selectable = false;
                row.sid = 0;
            }
            tiling = None;
        } else {
            group_rows.retain(|row| core_row_is_live(row, &proves));
            if group_rows.is_empty() && placements.is_empty() {
                note_projection_gate(&output, live_sid, "projection-no-live-bindings");
                continue;
            }
        }
        merge_fullscreen_rows(
            &mut group_rows,
            &output,
            &placements,
            &row.spaces,
            &user.spaces,
            mode,
        );
        if current_stale {
            // A stale core current disables every row in this group,
            // including the fullscreen slots: no highlight and no action
            // is offered while the native row cannot prove ownership.
            for row in &mut group_rows {
                if row.fullscreen.is_some() {
                    row.current = false;
                    row.selectable = false;
                    row.sid = 0;
                }
            }
        }
        if mode == IndicatorMode::Current
            && detached_unhomed
            && !group_rows
                .iter()
                .any(|row| row.fullscreen.is_some() && row.current)
        {
            note_projection_gate(&output, live_sid, "projection-current-no-slot");
            continue;
        }
        if group_rows.is_empty() {
            note_projection_gate(&output, live_sid, "projection-no-live-bindings");
            continue;
        }
        if current_stale {
            note_projection_gate(&output, live_sid, "projection-stale-current");
        } else if detached_unhomed {
            note_projection_gate(&output, live_sid, "projection-rendered-detached-unhomed");
        } else if matches!(detached_state, DetachedScreen::Homed(_)) {
            note_projection_gate(&output, live_sid, "projection-rendered-detached");
        } else {
            note_projection_gate(&output, live_sid, "projection-rendered-desktop");
        }
        groups += 1;
        // This group rendered: carry its same-cycle snapshot geometry
        // for menu ordering (never a new capture, never strip facts).
        menu_outputs.push(menu_output_for_display(&output, display, primary_h));
        if !current_stale {
            // A valid unhomed group has no current ordinal, so it never
            // names the single-group title or tiling target.
            only_group = current_ordinal.map(|current_ordinal| (current_ordinal, tiling));
        }
        let first_slot = projected.len() + 1;
        for (offset, mut row) in group_rows.into_iter().enumerate() {
            row.position = first_slot + offset;
            projected.push(row);
        }
    }
    if projected.is_empty() {
        note_projection_gate("-", 0, "projection-no-projected-rows");
        return Ok(hidden(
            "no provable core pager group: no live native Space backs a retained core row; refusing phantom rows"
                .to_owned(),
        ));
    }
    // Several native displays attached: native spare creation stays a
    // single-display capability (the owner also refuses it), so render the
    // spare disabled instead of offering an action that cannot dispatch.
    // The single-display MX6/creation path is unchanged.
    let multi_attached = ns.len() > 1;
    if multi_attached {
        for row in &mut projected {
            if row.core.as_ref().is_some_and(|core| core.spare) {
                row.selectable = false;
            }
        }
    }
    let (title, tiling) = match (groups, only_group) {
        (1, Some((current_ordinal, tiling))) if !multi_attached => {
            (current_ordinal.to_string(), tiling)
        }
        // Several outputs are current at once, or several displays are
        // attached: no single workspace unambiguously owns the toggle.
        _ => (String::new(), None),
    };
    Ok(IndicatorProjection {
        visible: true,
        hidden_reason: None,
        title,
        rows: projected,
        tiling,
        menu_outputs,
    })
}

/// Resolve one queued CORE-row segment click binding: the UI generation
/// and topology revision the render was built from. Render-time position
/// and anchor SID are deliberately NOT consulted here (core order may
/// skew against native order — the click targets the exact core id
/// through the driver's generation-scoped side-table, verified against
/// the coherent latest reply by [`verify_core_row_click`]). Any
/// generation or revision drift refuses instead of selecting the wrong
/// workspace.
pub fn resolve_core_click(
    click: IndicatorClick,
    current_generation: u64,
    fresh_revision: u64,
) -> Result<(), String> {
    if click.ui_generation != current_generation {
        return Err(format!(
            "stale workspace click discarded: status view rebuilt after render (generation {} != current {current_generation}); no select dispatched",
            click.ui_generation
        ));
    }
    if click.topology_revision != fresh_revision {
        return Err(format!(
            "stale workspace click discarded: topology revision moved after render ({} != current {fresh_revision}); no select dispatched",
            click.topology_revision
        ));
    }
    Ok(())
}

/// Verify one queued CORE-row click against the rendered row plus the
/// coherent latest reply, returning the exact-id select action. Fences,
/// in order:
/// - render identity: the click payload must name the rendered row's own
///   position and anchor SID (a forged payload naming another row, or a
///   payload replayed against a different render, refuses);
/// - armed route: positions past the `1..=9` select range refuse, and a
///   rendered row that is not `selectable` refuses (disabled past-nine
///   rows and pending unbound rows never arm);
/// - UI generation plus topology revision (rebuilt UI or moved topology
///   refuses, via [`resolve_core_click`]);
/// - pending unbound non-spare rows refuse as pending backing;
/// - the latest coherent snapshot must carry the same core generation as
///   the render (a core-side move the native revision cannot see
///   refuses);
/// - its desires must still name the exact `(output, workspace)` id with
///   the same native binding and the same effective spare predicate
///   (`trailing && binding is None`, mirroring the projection rule — a
///   bound trailing row stays ordinary, so raw marker flips under a
///   stable binding do not refuse; an arrived/moved binding, a vanished
///   desire, or a flipped effective spare refuses);
/// - its presentation pager must still carry the workspace with the same
///   effective spare predicate (a vanished row or a lost unbound marker
///   refuses instead of selecting the id against a moved ring; a bound
///   row's raw marker flip under the same stable binding stays ordinary
///   and does not refuse).
///
/// The returned action selects exactly that core id through the existing
/// `SelectWorkspace` route — the native anchor stays a freshness fence
/// only, never the actuation target.
#[allow(clippy::too_many_arguments)]
pub fn verify_core_row_click(
    click: IndicatorClick,
    rendered: &IndicatorRow,
    current_generation: u64,
    fresh_revision: u64,
    render_core_generation: &str,
    presentation: &tiler_core::world_report::WorldPresentationV4,
    desires: &[tiler_core::world_report::WorkspaceDesire],
    snapshot_generation: &str,
) -> Result<InputSemanticAction, String> {
    let Some(core) = rendered.core.as_ref() else {
        return Err(
            "stale workspace click discarded: rendered row carries no core identity; no select dispatched"
                .to_owned(),
        );
    };
    if click.position != rendered.position {
        return Err(format!(
            "stale workspace click discarded: click position {} does not match rendered row {}; no select dispatched",
            click.position, rendered.position
        ));
    }
    if click.expected_sid != rendered.sid {
        return Err(format!(
            "stale workspace click discarded: click identity moved under the click (row {} changed); no select dispatched",
            rendered.position
        ));
    }
    if rendered.ordinal == 0 || rendered.ordinal > 9 {
        return Err(format!(
            "workspace segment {} has no armed select route (armed range is 1..=9); refusing instead of selecting the wrong Space",
            rendered.ordinal
        ));
    }
    if !rendered.selectable {
        return Err(format!(
            "stale workspace click discarded: rendered row {} is not selectable; no select dispatched",
            rendered.position
        ));
    }
    resolve_core_click(click, current_generation, fresh_revision)?;
    if !core.spare && core.native_binding.is_none() {
        return Err(format!(
            "stale workspace click discarded: row {} still pending native backing; no select dispatched",
            rendered.position
        ));
    }
    if snapshot_generation != render_core_generation {
        return Err(
            "stale workspace click discarded: core generation moved after render; no select dispatched"
                .to_owned(),
        );
    }
    let Some(desire) = desires
        .iter()
        .find(|row| row.output.0 == core.output && row.id == core.workspace)
    else {
        return Err(
            "stale workspace click discarded: rendered workspace no longer desired; no select dispatched"
                .to_owned(),
        );
    };
    if desire.native_binding != core.native_binding {
        return Err(format!(
            "stale workspace click discarded: native binding arrived or moved under the click (row {} changed); no select dispatched",
            rendered.position
        ));
    }
    // Effective spare mirrors the projection rule (marker && unbound):
    // a bound trailing row projects ordinary (spare=false) with both raw
    // markers true, so comparing raw markers to `core.spare` would always
    // refuse it. Bound marker role changes under a stable binding keep the
    // effective predicate false and do not refuse: the exact-id select
    // does not depend on the trailing role once bound. Unbound spare
    // transitions (marker loss or binding arrival) flip the predicate and
    // still refuse.
    let desire_spare = desire.trailing && desire.native_binding.is_none();
    if desire_spare != core.spare {
        return Err(format!(
            "stale workspace click discarded: trailing designation moved under the click (row {} changed); no select dispatched",
            rendered.position
        ));
    }
    let pager_holds = presentation
        .pager
        .iter()
        .find(|screen| screen.output == core.output)
        .and_then(|screen| {
            screen
                .workspaces
                .iter()
                .find(|row| row.id == core.workspace)
        })
        .is_some_and(|row| (row.trailing && desire.native_binding.is_none()) == core.spare);
    if !pager_holds {
        return Err(format!(
            "stale workspace click discarded: pager row vanished or marker moved under the click (row {} changed); no select dispatched",
            rendered.position
        ));
    }
    Ok(InputSemanticAction::IndicatorSelectWorkspace {
        output: core.output.clone(),
        workspace: core.workspace.clone(),
    })
}

/// Verify one queued unhomed fullscreen slot click against the rendered
/// row, the current render generation, the fresh topology revision, and
/// the clicked output's fresh native full Space row. The exact surface is
/// never reinterpreted: the click must carry the rendered slot position
/// and the slot's native SID, the SID must still appear exactly once as a
/// native `Fullscreen` Space in this output's fresh row, and the render
/// must still be current. The returned action names the exact core output
/// and detached surface plus the rendered reply's stamp; it travels the
/// ordinary command lane, where the core revalidates at execution.
///
/// `fresh_full_spaces` is the clicked output's full native Space list
/// (user and fullscreen alike, native order), already joined to exactly
/// one display by output/UUID; `fresh_space_type` is the same read's
/// typed classification for the clicked SID.
pub fn verify_fullscreen_slot_click(
    click: IndicatorClick,
    rendered: &IndicatorRow,
    current_generation: u64,
    fresh_revision: u64,
    fresh_full_spaces: &[u64],
    fresh_space_type: Option<crate::ffi::SlsSpaceType>,
) -> Result<InputSemanticAction, String> {
    let Some(fullscreen) = rendered.fullscreen.as_ref() else {
        return Err(
            "stale fullscreen slot click discarded: rendered row carries no fullscreen identity; no select dispatched"
                .to_owned(),
        );
    };
    if click.kind != IndicatorClickKind::Fullscreen {
        return Err(
            "stale fullscreen slot click discarded: click kind is not a fullscreen slot; no select dispatched"
                .to_owned(),
        );
    }
    if click.position == 0 || click.position != rendered.position {
        return Err(format!(
            "stale fullscreen slot click discarded: click position {} does not match rendered slot {}; no select dispatched",
            click.position, rendered.position
        ));
    }
    if click.expected_sid == 0
        || click.expected_sid != rendered.sid
        || click.expected_sid != fullscreen.sid
    {
        return Err(format!(
            "stale fullscreen slot click discarded: click identity does not name rendered slot {}; no select dispatched",
            rendered.position
        ));
    }
    if !rendered.selectable {
        return Err(format!(
            "stale fullscreen slot click discarded: rendered slot {} is unavailable; no select dispatched",
            rendered.position
        ));
    }
    if current_generation == 0 || click.ui_generation != current_generation {
        return Err(format!(
            "stale fullscreen slot click discarded: status view rebuilt after render (generation {} != current {current_generation}); no select dispatched",
            click.ui_generation
        ));
    }
    if fresh_revision == 0 || click.topology_revision != fresh_revision {
        return Err(format!(
            "stale fullscreen slot click discarded: topology revision unproven or moved after render ({} != fresh {fresh_revision}); no select dispatched",
            click.topology_revision
        ));
    }
    if fullscreen.output.is_empty() || fullscreen.surface.is_empty() {
        return Err("fullscreen slot click identity unprovable".to_owned());
    }
    if fresh_full_spaces
        .iter()
        .filter(|sid| **sid == fullscreen.sid)
        .count()
        != 1
        || fresh_space_type != Some(crate::ffi::SlsSpaceType::Fullscreen)
    {
        return Err(format!(
            "stale fullscreen slot click discarded: surface {} is not exactly one live fullscreen Space on output {}; no select dispatched",
            fullscreen.surface, fullscreen.output
        ));
    }
    Ok(InputSemanticAction::IndicatorSelectFullscreenSlot {
        output: fullscreen.output.clone(),
        surface: fullscreen.surface.clone(),
        // The clicked render's exact reply stamp, never a newer one read
        // at drain time: the ordinary command carries this identity and
        // the core revalidates freshness at execution.
        rendered_generation: fullscreen.stamp.generation.clone(),
        rendered_revision: fullscreen.stamp.revision,
        rendered_observation_seq: fullscreen.stamp.observation_seq,
    })
}

// -- Click mapping ------------------------------------------------------------

/// Which rendered slot a click binding came from. The drain routes
/// on this kind alone: numbered bindings never fall back to trailing
/// creation, trailing bindings never resolve as numbered selects.
/// Carried by value from render to drain so a queued click can never
/// be reinterpreted against a newer render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorClickKind {
    Numbered,
    Trailing,
    /// One rendered unhomed fullscreen slot: it never falls back to a
    /// numbered or trailing route; the exact surface is revalidated live
    /// before the typed core authorization.
    Fullscreen,
}

impl IndicatorClickKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Numbered => "numbered",
            Self::Trailing => "trailing",
            Self::Fullscreen => "fullscreen",
        }
    }
}

/// Immutable per-segment click binding, captured at render time: the
/// slot kind plus the 1-based position the segment showed, the SID it
/// showed (numbered: the Space at that position; trailing: the
/// render-time native last SID), the UI generation that rendered it
/// (see [`IndicatorDriver`]), and the topology revision the row was
/// built from. Plain data; crosses the AppKit channel by value so a
/// queued click can never be reinterpreted against a newer render.
/// Never logged beyond position/kind tokens by callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndicatorClick {
    pub kind: IndicatorClickKind,
    pub position: usize,
    pub expected_sid: u64,
    pub ui_generation: u64,
    pub topology_revision: u64,
}

/// Render-time binding of the current-workspace tiling toggle menu item:
/// the UI generation the item was rendered under. Plain data forwarded by
/// value over the bounded channel, so an AppKit click can never be
/// reinterpreted against a newer render (only generation drift refuses;
/// there is no position, SID, or ordinal to reinterpret).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndicatorToggleClick {
    pub ui_generation: u64,
}

/// Sentinel tag of the current-workspace ("Tile current workspace") menu
/// item. Workspace rows carry 1-based positions, so tag 0 can never name
/// a workspace row: the workspace-row readback filter
/// ([`is_workspace_row_tag`]) therefore never reports the current item
/// (or any other fixed row, which carries a negative tag) as a row.
pub const TOGGLE_TILING_MENU_TAG: isize = 0;

/// Quit row tag: the one fixed row with a distinct tag, solely so the
/// native disarm path can exempt Quit (a stale workspace render never
/// revokes the stop). Every other fixed row shares the sentinel tag 0,
/// so [`is_workspace_row_tag`] keeps reporting workspace rows only.
pub const QUIT_MENU_TAG: isize = -1;

/// Whether one live menu item tag names a workspace row (1-based position)
/// rather than a fixed row (status, current, defaults, heading, Settings,
/// Quit). Those rows are controls, not workspace rows, so row readbacks
/// must skip them.
#[must_use]
pub fn is_workspace_row_tag(tag: isize) -> bool {
    tag > 0
}

/// Resolve one queued tiling-toggle click to its explicit intent. Equal
/// generations forward [`InputSemanticAction::IndicatorToggleWorkspaceTiling`];
/// any drift refuses instead of toggling under a render the user did not
/// see. No ordinal is consulted: the target resolves adapter-side from
/// retained homing at execution, so a stale ordinal can never select
/// the wrong workspace's mode.
pub fn toggle_click_action(
    ui_generation: u64,
    current_generation: u64,
) -> Result<InputSemanticAction, String> {
    if ui_generation != current_generation {
        return Err(format!(
            "stale tiling toggle discarded: status view rebuilt after render (g{ui_generation} != current {current_generation}); no toggle dispatched"
        ));
    }
    Ok(InputSemanticAction::IndicatorToggleWorkspaceTiling)
}

/// Single-slot sticky in-process stop latch for the mirror menu's Quit
/// item: the native target holds an `Arc` clone and calls
/// [`Self::request`] on a pick; the tile loop reads
/// [`Self::requested`] beside the exact-run watchdog stop and again
/// immediately before draining workspace/toggle picks, so Quit wins
/// over picks queued ahead of it and takes the same stopped cleanup.
/// There is no channel and no generation fence: menu tracking blocks
/// rebuilds while the menu is open, and Quit names stopping this
/// process rather than a workspace mutation, so no render drift can
/// redirect it. The first request latches forever; repeats are no-ops,
/// which also lets one native target serve the handle's whole lifetime.
#[derive(Debug, Default)]
pub struct IndicatorQuitLatch {
    requested: std::sync::atomic::AtomicBool,
}

impl IndicatorQuitLatch {
    /// Latch the stop request (idempotent, callable from the native
    /// menu target on the main thread).
    pub fn request(&self) {
        self.requested
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether any Quit pick has latched.
    #[must_use]
    pub fn requested(&self) -> bool {
        self.requested.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Host state for the shared mirror-menu rules beyond the projected
/// rows: the current workspace's proven mode, the new-workspace default,
/// and whether a Settings launcher exists. Production macOS has no
/// default store/reload and no Settings launcher wired, so
/// [`Self::production`] always leaves the default unknown and Settings
/// unavailable; tests pass explicit values to pin the mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndicatorMenuState {
    pub current_tiled: Option<bool>,
    pub default_tiled: Option<bool>,
    pub settings_available: bool,
}

impl IndicatorMenuState {
    /// Production inputs from the projection's proven tiling mode: the
    /// current row follows it (disabled when unproven), both defaults
    /// stay unknown/disabled (no macOS default store), and Settings
    /// stays unavailable (no launcher wired).
    #[must_use]
    pub fn production(tiling: Option<tiler_core::world_report::TilingMode>) -> Self {
        Self {
            current_tiled: tiling.map(|mode| mode == tiler_core::world_report::TilingMode::Tiled),
            default_tiled: None,
            settings_available: false,
        }
    }
}

/// Typed pick binding of one mirror-menu row, decided here in
/// the portable layer so the native renderer never re-matches core row
/// kinds: the current row is generation-bound to the toggle route, a
/// workspace row names its segment position (the renderer pairs it with
/// that segment's target; `enabled` carries selectability, so an
/// unselectable row renders disabled and its drain still refuses),
/// Quit routes to the stop latch, the new-workspaces parent opens a
/// submenu (`notice_after` keeps the native capability notice after
/// it - the notice follows the default row, now the submenu parent),
/// and every other row (status, output headings, Settings, any
/// conflict) is inert with no selectable action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorMenuBinding {
    Current { ui_generation: u64 },
    Workspace { position: usize },
    Quit,
    Default { notice_after: bool },
    Inert,
}

/// One submenu child of the new-workspaces parent: the core choice
/// label and its checked mark. Children are display-only on macOS
/// (no default-write route exists here): the renderer keeps them
/// disabled with the check shown, exactly as the flat default rows
/// were before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndicatorMenuChild {
    pub label: &'static str,
    pub checked: bool,
}

/// One mirror-menu row carrying the shared verdict (label,
/// enabled, checked, separator) from
/// [`tiler_core::app_menu::app_menu_rows`] plus its typed
/// [`IndicatorMenuBinding`] and submenu `children` (non-empty only
/// on the new-workspaces parent). The native renderer inserts a
/// separator item before each row whose `separator_before` verdict
/// is set (never as the first item). The label borrows a host-supplied label
/// or owns a core-minted one, so this row is `Clone` but not `Copy`.
/// Workspace rows arrive in core display order, which may differ
/// from projection order when core sorts output groups; the portable
/// layer consumes each core row's `workspace_index` internally to
/// resolve its captured segment pick into the typed binding, so the
/// row itself carries only that exact position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndicatorMenuRow<'a> {
    pub label: Cow<'a, str>,
    pub enabled: bool,
    pub checked: bool,
    pub separator_before: bool,
    pub binding: IndicatorMenuBinding,
    pub children: Vec<IndicatorMenuChild>,
}

/// Build the shared-menu inputs from one projection: no conflict row
/// (macOS has no conflict detector; the native capability notice is a
/// separate item the renderer keeps), no status source (the shared
/// "Status unavailable" fallback renders), the state's current/default
/// verdicts, and Quit supported through [`IndicatorQuitLatch`]. Rows
/// group by output in first-appearance order; each group's `key` is
/// the stable core output identity (empty for legacy rows carrying
/// neither a core nor a fullscreen output - the single-group case).
/// Each group's origin/primary comes from `menu_outputs` (the
/// projection's same-cycle snapshot facts, matched by key); a group
/// with no matching fact - legacy/diagnostic rows, or a display whose
/// origin was not exactly representable - reports unknown origin, and
/// core orders unknown-origin groups by key alone, after any
/// known-origin group. Each workspace supplies only
/// structured facts - a numbered target with its ordinal,
/// `occupancy_unknown` iff known `Unknown`, `spare` from the explicit
/// core designation, `active` (the row's current mark, detached-backed
/// included) and `selectable`; a fullscreen slot supplies the
/// fullscreen target. Core mints every label from those facts; no
/// label is inferred from the segment glyphs, which stay strip-only.
/// The trailing slot, when offered, joins the last group as the
/// append target (a lone unknown-key group when no rows precede it);
/// an unknown append is disabled by core while its checked state
/// stays the host's `active`.
#[must_use]
pub fn app_menu_input(
    rows: &[IndicatorRow],
    trailing: Option<(TrailingSlot, SpaceOccupancy)>,
    state: &IndicatorMenuState,
    menu_outputs: &[IndicatorMenuOutput],
) -> tiler_core::app_menu::AppMenuInput {
    use tiler_core::app_menu::{AppMenuOutput, AppMenuWorkspace, AppMenuWorkspaceTarget};
    // Rows arrive grouped by output (the projection emits one run per
    // output, matching the segment assembly's separators), so grouping
    // is a single linear pass against the borrowed last key; the key
    // is cloned only when a new group opens.
    let mut last_key: Option<&str> = None;
    let mut outputs: Vec<AppMenuOutput> = Vec::new();
    for row in rows {
        let key = row
            .core
            .as_ref()
            .map(|core| core.output.as_str())
            .or_else(|| row.fullscreen.as_ref().map(|slot| slot.output.as_str()))
            .unwrap_or("");
        if !last_key.is_some_and(|previous| previous == key) {
            let (origin, primary) = menu_outputs
                .iter()
                .find(|output| output.key == key)
                .map(|output| (output.origin, output.primary))
                .unwrap_or((None, false));
            outputs.push(AppMenuOutput {
                key: key.to_owned(),
                origin,
                primary,
                workspaces: Vec::new(),
            });
            last_key = Some(key);
        }
        let target = if row.fullscreen.is_some() {
            AppMenuWorkspaceTarget::Fullscreen
        } else {
            AppMenuWorkspaceTarget::Numbered(u32::try_from(row.ordinal).unwrap_or(u32::MAX))
        };
        outputs
            .last_mut()
            .expect("group pushed for a new key or continued")
            .workspaces
            .push(AppMenuWorkspace {
                target,
                occupancy_unknown: row.occupancy == SpaceOccupancy::Unknown,
                spare: row.core.as_ref().is_some_and(|core| core.spare),
                active: row.current,
                selectable: row.selectable,
            });
    }
    if let Some((_, occupancy)) = trailing {
        if outputs.is_empty() {
            outputs.push(AppMenuOutput {
                key: String::new(),
                origin: None,
                primary: false,
                workspaces: Vec::new(),
            });
        }
        outputs
            .last_mut()
            .expect("trailing joins an existing or new group")
            .workspaces
            .push(AppMenuWorkspace {
                target: AppMenuWorkspaceTarget::Append,
                occupancy_unknown: occupancy == SpaceOccupancy::Unknown,
                spare: false,
                active: false,
                selectable: occupancy == SpaceOccupancy::Occupied,
            });
    }
    tiler_core::app_menu::AppMenuInput {
        conflict_label: None,
        status_label: None,
        current_tiled: state.current_tiled,
        default_tiled: state.default_tiled,
        outputs,
        settings_available: state.settings_available,
        quit_supported: true,
    }
}

/// Render the borrowed mirror-menu rows for one [`AppMenuInput`] through
/// the shared rules, binding each row to its pick route: `rows` (plus
/// the trailing slot last) supply the workspace positions in the same
/// order [`app_menu_input`] grouped them, and `ui_generation` binds
/// the current-workspace toggle. Core may sort output groups for
/// display, so a workspace row's pick is resolved through its
/// `workspace_index` (original input group and row indices) against
/// that producer order - never through display order, which would
/// hand a sorted group's rows another group's segment positions. The
/// caller keeps `input` alive for the rows' lifetime and hands the
/// slice straight to the renderer.
#[must_use]
pub fn indicator_menu_rows<'a>(
    input: &'a tiler_core::app_menu::AppMenuInput,
    rows: &[IndicatorRow],
    trailing: Option<(TrailingSlot, SpaceOccupancy)>,
    ui_generation: u64,
) -> Vec<IndicatorMenuRow<'a>> {
    use tiler_core::app_menu::AppMenuRowKind as Kind;
    // Original input group/row index -> captured position, via one
    // start offset per input group into the producer-order stream
    // (rows, then the trailing slot at exactly `rows.len()`), so
    // core's display sort cannot misroute a pick. A workspace row
    // whose index has no supplied position binds inert and renders
    // disabled/unchecked - never a fabricated position 0.
    let mut group_offsets: Vec<usize> = Vec::with_capacity(input.outputs.len());
    let mut offset = 0usize;
    for output in &input.outputs {
        group_offsets.push(offset);
        offset += output.workspaces.len();
    }
    let position_at = |index: Option<(usize, usize)>| {
        index.and_then(|(group, row)| {
            let flat = group_offsets.get(group)? + row;
            rows.get(flat)
                .map(|captured| captured.position)
                .or_else(|| {
                    if flat == rows.len() {
                        trailing.map(|(slot, _)| slot.position)
                    } else {
                        None
                    }
                })
        })
    };
    tiler_core::app_menu::app_menu_rows(input)
        .into_iter()
        .map(|row| {
            let (binding, routed) = match row.kind {
                Kind::Current => (IndicatorMenuBinding::Current { ui_generation }, true),
                Kind::Workspace => match position_at(row.workspace_index) {
                    Some(position) => (IndicatorMenuBinding::Workspace { position }, true),
                    None => (IndicatorMenuBinding::Inert, false),
                },
                Kind::Quit => (IndicatorMenuBinding::Quit, true),
                Kind::Default => (IndicatorMenuBinding::Default { notice_after: true }, true),
                Kind::Conflict | Kind::Status | Kind::Output | Kind::Settings => {
                    (IndicatorMenuBinding::Inert, true)
                }
            };
            let children = row
                .children
                .iter()
                .map(|child| IndicatorMenuChild {
                    label: child.label,
                    checked: child.checked && routed,
                })
                .collect();
            IndicatorMenuRow {
                label: row.label,
                enabled: row.enabled && routed,
                checked: row.checked && routed,
                separator_before: row.separator_before,
                binding,
                children,
            }
        })
        .collect()
}

/// Resolve one queued NUMBERED segment click against the CURRENT render
/// generation and a FRESH native-order user row plus its revision to the
/// armed select action. Numbered-only: a trailing-kind payload refuses
/// here (never selects), and stale numbered clicks never fall back to
/// trailing creation (route through [`resolve_indicator_click`], never
/// this function plus a trailing retry). Every staleness refuses with an
/// explicit reason instead of selecting the wrong Space: a UI rebuild
/// between render and drain (generation drift), a topology change between
/// render and drain (revision drift), a row that moved under the click
/// (SID mismatch), a vanished position, and positions past the armed
/// `1..=9` range (no armed route). The returned action still travels the
/// full guarded lane (engine unarmed / busy / topology gates plus the
/// drain's fresh fences and verified arrival), so this mapping is
/// necessary but never sufficient for a switch.
pub fn resolve_click(
    click: IndicatorClick,
    current_generation: u64,
    fresh_spaces: &[u64],
    fresh_revision: u64,
) -> Result<InputSemanticAction, String> {
    if click.kind != IndicatorClickKind::Numbered {
        return Err(
            "stale workspace click discarded: trailing slot click is never a numbered select; no select dispatched"
                .to_owned(),
        );
    }
    if click.position == 0 || click.position > 9 {
        return Err(format!(
            "workspace segment {} has no armed select route (armed range is 1..=9); refusing instead of selecting the wrong Space",
            click.position
        ));
    }
    if click.expected_sid == 0 {
        return Err("workspace click identity unprovable".to_owned());
    }
    if click.ui_generation != current_generation {
        return Err(format!(
            "stale workspace click discarded: status view rebuilt after render (generation {} != current {current_generation}); no select dispatched",
            click.ui_generation
        ));
    }
    if click.topology_revision != fresh_revision {
        return Err(format!(
            "stale workspace click discarded: topology revision moved after render ({} != current {fresh_revision}); no select dispatched",
            click.topology_revision
        ));
    }
    match fresh_spaces.get(click.position - 1) {
        Some(sid) if *sid == click.expected_sid => Ok(InputSemanticAction::WorkspaceSelect {
            index: click.position as u8,
        }),
        Some(_) => Err(format!(
            "stale workspace click discarded: native row moved under the click (row {} changed); no select dispatched",
            click.position
        )),
        None => Err(format!(
            "stale workspace click discarded: native row {} no longer exists; no select dispatched",
            click.position
        )),
    }
}

/// Map one menu click (1-based `position` tag plus the SID the row showed at
/// menu-build time) against a FRESH native-order user row to the armed
/// select action. The fresh row — not the tag alone — decides: a row that
/// moved under the open menu discards stale instead of selecting the wrong
/// Space, positions past the armed `1..=9` range refuse with an explicit
/// reason (they have no armed route), and a vanished position refuses.
/// The returned action still travels the full guarded lane (engine unarmed /
/// busy / topology gates plus the drain's fresh fences and verified
/// arrival), so this mapping is necessary but never sufficient for a
/// switch.
pub fn click_action(
    position: usize,
    expected_sid: u64,
    fresh_spaces: &[u64],
) -> Result<InputSemanticAction, String> {
    if position == 0 || position > 9 {
        return Err(format!(
            "workspace row {position} has no armed select route (armed range is 1..=9); refusing instead of selecting the wrong Space"
        ));
    }
    if expected_sid == 0 {
        return Err("workspace click identity unprovable".to_owned());
    }
    match fresh_spaces.get(position - 1) {
        Some(sid) if *sid == expected_sid => Ok(InputSemanticAction::WorkspaceSelect {
            index: position as u8,
        }),
        Some(_) => Err(format!(
            "stale workspace click discarded: native row moved under the menu (row {position} changed); no select dispatched"
        )),
        None => Err(format!(
            "stale workspace click discarded: native row {position} no longer exists; no select dispatched"
        )),
    }
}

// -- Trailing slot (pure offline seam; product indicator stays existing-only)

/// One trailing action slot: the 1-based position the extra segment would
/// show (always `spaces.len() + 1` at render time). The slot carries no SID
/// (the trailing Space may not exist yet); the drain ensures it (reuse
/// proven-empty last, else exact append) and never double-creates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrailingSlot {
    pub position: usize,
}

/// Project the trailing action slot over one native-order user row
/// (`None` = no extra slot: reuse the last existing slot instead of
/// duplicating it, or no slot at all). Rules:
/// - `Off` mode, non-single display, or unprovable row: `None` (same
///   hidden/provable rules as [`project_indicator`]).
/// - `spaces.len() >= MAX_ORDERED`: `None` (shared bound reached).
/// - Last occupancy `Empty`: `None` (reuse the last existing slot — the
///   drain reuses proven-empty last; never double-create).
/// - Last `Occupied` or `Unknown`: `Some` slot at `len + 1` — the
///   indicator offers the trailing action even when the last is occupied;
///   unknown still offers the slot (the drain refuses unknown emptiness
///   instead of appending).
/// - `Current` mode: trailing slot is offered only when the single shown
///   row is the last row (same rule over the full row); callers pass the
///   full row regardless of mode.
#[must_use]
pub fn project_trailing_slot(
    spaces: &[u64],
    current: u64,
    display_count: usize,
    mode: IndicatorMode,
    last_occupancy: SpaceOccupancy,
) -> Option<TrailingSlot> {
    if mode == IndicatorMode::Off || display_count != 1 {
        return None;
    }
    if spaces.is_empty() || spaces.contains(&0) || !spaces.contains(&current) {
        return None;
    }
    if spaces.len() >= tiler_core::workspace::MAX_ORDERED {
        return None;
    }
    match last_occupancy {
        SpaceOccupancy::Empty => None,
        SpaceOccupancy::Occupied | SpaceOccupancy::Unknown => Some(TrailingSlot {
            position: spaces.len() + 1,
        }),
    }
}

/// Title for the trailing action segment: `"+"` when the last Space is
/// proven occupied (pressing appends), `"+?"` when occupancy is unknown
/// (shown unavailable and disabled, never falsely empty). Proven-empty
/// last reuses the existing slot, so no trailing segment renders.
#[must_use]
pub fn trailing_segment_title(slot: TrailingSlot, last_occupancy: SpaceOccupancy) -> String {
    let _ = slot;
    match last_occupancy {
        SpaceOccupancy::Occupied => "+".to_owned(),
        SpaceOccupancy::Empty | SpaceOccupancy::Unknown => "+?".to_owned(),
    }
}

/// Immutable trailing click binding, captured at render time: the UI
/// generation and topology revision that rendered the trailing slot plus
/// the render-time row length and last SID. Plain data; a queued click can
/// never be reinterpreted against a newer render or topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrailingClick {
    pub ui_generation: u64,
    pub topology_revision: u64,
    pub render_len: usize,
    pub render_last_sid: u64,
}

/// Resolve one queued trailing click against the CURRENT render generation
/// and a FRESH native-order user row plus its revision to the trailing
/// select action (`index 0`). Every staleness refuses with an explicit
/// reason instead of creating/selecting the wrong Space: a UI rebuild
/// between render and drain (generation drift), a topology change between
/// render and drain (revision drift), or a row that moved under the click
/// (length or last-SID mismatch). The returned action still travels the
/// full guarded lane (explicit test arming, single-display, gates, drain
/// fences, verified arrival), so this mapping is necessary but never
/// sufficient for a switch. Stay-0 has no route and is never constructed.
pub fn resolve_trailing_click(
    click: TrailingClick,
    current_generation: u64,
    fresh_spaces: &[u64],
    fresh_revision: u64,
) -> Result<InputSemanticAction, String> {
    if click.render_len == 0 || click.render_last_sid == 0 {
        return Err("trailing click identity unprovable".to_owned());
    }
    if click.ui_generation != current_generation {
        return Err(format!(
            "stale trailing click discarded: status view rebuilt after render (generation {} != current {current_generation}); no select dispatched",
            click.ui_generation
        ));
    }
    if click.topology_revision != fresh_revision {
        return Err(format!(
            "stale trailing click discarded: topology revision moved after render ({} != current {fresh_revision}); no select dispatched",
            click.topology_revision
        ));
    }
    if fresh_spaces.len() != click.render_len {
        return Err(
            "stale trailing click discarded: native row length moved under the click; no select dispatched"
                .to_owned(),
        );
    }
    match fresh_spaces.last() {
        Some(sid) if *sid == click.render_last_sid => Ok(InputSemanticAction::WorkspaceSelect {
            index: 0,
        }),
        Some(_) => Err(
            "stale trailing click discarded: native row moved under the click (last SID changed); no select dispatched"
                .to_owned(),
        ),
        None => Err(
            "stale trailing click discarded: native row empty; no select dispatched".to_owned(),
        ),
    }
}

/// Route one queued render binding to its armed select action by the kind
/// carried at render time: numbered bindings resolve only through
/// [`resolve_click`], trailing bindings only through
/// [`resolve_trailing_click`]. No fallback exists in either direction: a
/// stale numbered click (row shrank, reordered, or drifted) refuses as
/// stale instead of creating a trailing Space, and a numbered-kind
/// payload at a trailing position refuses the same way. `trailing_enabled`
/// threads the capability gate explicitly (production `false` refuses
/// trailing before the engine lane); callers pass
/// [`crate::workspace_input::TRAILING_CAPABILITY_ENABLED`], tests pass
/// explicit `true`/`false`. The returned action still travels the full
/// guarded lane, so this routing is necessary but never sufficient.
pub fn resolve_indicator_click(
    click: IndicatorClick,
    current_generation: u64,
    fresh_spaces: &[u64],
    fresh_revision: u64,
    trailing_enabled: bool,
) -> Result<InputSemanticAction, String> {
    match click.kind {
        IndicatorClickKind::Numbered => {
            resolve_click(click, current_generation, fresh_spaces, fresh_revision)
        }
        IndicatorClickKind::Trailing => {
            if !trailing_enabled {
                return Err(
                    "trailing slot unarmed: no trailing append runs; no select dispatched"
                        .to_owned(),
                );
            }
            resolve_trailing_click(
                TrailingClick {
                    ui_generation: click.ui_generation,
                    topology_revision: click.topology_revision,
                    render_len: click.position.saturating_sub(1),
                    render_last_sid: click.expected_sid,
                },
                current_generation,
                fresh_spaces,
                fresh_revision,
            )
        }
        IndicatorClickKind::Fullscreen => Err(
            "fullscreen slot click requires the exact surface route; no positional select dispatched"
                .to_owned(),
        ),
    }
}

/// Diagnostic-only pick of the ACTUAL rendered trailing binding for the
/// `--diag-trailing-click` harness: copies the trailing binding off the
/// live AppKit targets (position, expected SID, generation, revision -
/// the same tuple [`crate::ffi::WorkspaceIndicator::segment_targets`]
/// reads off the retained target objects, never the cached driver model
/// and never a reconstructed select-0 substitute) and returns it only
/// when its segment reads enabled there (the live trailing slot: proven
/// occupied last; a disabled `+?` slot refuses instead of injecting -
/// the drain would refuse its unknown occupancy anyway). `None` when no
/// trailing slot rendered, when several render (ambiguous, never guessed),
/// or when the slot reads disabled. The returned binding still travels
/// the full guarded lane ([`resolve_indicator_click`] with the capability
/// gate plus engine admission plus the drain's fresh fences and verified
/// arrival), so this pick is necessary but never sufficient for a switch.
/// Pure over the readback tuples; unit-tested.
#[must_use]
pub fn diag_rendered_trailing_click(
    targets: &[(usize, u64, u64, u64, IndicatorClickKind)],
    enabled_at: &dyn Fn(usize) -> bool,
) -> Option<IndicatorClick> {
    let mut trailing = targets
        .iter()
        .filter(|row| row.4 == IndicatorClickKind::Trailing);
    let (position, expected_sid, ui_generation, topology_revision, kind) = *trailing.next()?;
    if trailing.next().is_some() {
        return None;
    }
    if !enabled_at(position) {
        return None;
    }
    Some(IndicatorClick {
        kind,
        position,
        expected_sid,
        ui_generation,
        topology_revision,
    })
}

/// Bound one discard reason for the log: reasons name positions,
/// generations, and revisions only (never SIDs, bundles, or titles);
/// truncation keeps the line bounded while staying honest about which
/// fence refused.
#[must_use]
pub fn bound_click_discard_reason(reason: &str) -> String {
    const LIMIT: usize = 160;
    if reason.len() <= LIMIT {
        reason.to_owned()
    } else {
        format!("{}...", &reason[..LIMIT])
    }
}

// -- Occupancy summary (pure) -------------------------------------------------

/// One enumerated window for the occupancy summary: plain IDs plus the
/// classifier facts plus the live membership read (`Err` = unknown, never
/// "no Space"). Built live from
/// [`crate::mc_observe::enumerate_window_members`]; tests inject fakes.
#[derive(Debug, Clone, PartialEq)]
pub struct MemberView {
    pub wid: u32,
    pub pid: u32,
    pub bundle: String,
    pub layer: i32,
    pub onscreen: bool,
    pub w: f64,
    pub h: f64,
    pub exe: Option<String>,
    pub exe_alias: Option<String>,
    pub ax_windows_absent: Option<bool>,
    pub spaces: Result<Vec<u64>, ()>,
}

/// Summarize occupancy plus the representative bundle for every Space in
/// `spaces` over one enumeration. Shell chrome never counts (the
/// [`crate::mc_probe::classify_window_full`] rule with `spaces` as the user
/// set, per Space as the temp — exactly the
/// [`crate::workspace_select::SelectionBackend::empty`] rule, batched).
/// A Space is `Occupied` only on a proven positively-sized member homed
/// exactly to it; any unknown membership or unreadable/zero-area geometry
/// that could sit on it reads `Unknown`; otherwise `Empty`.
///
/// The representative bundle is deterministic: the frontmost PID's member
/// wins when it sits on the Space, else the lowest `(pid, wid)` member;
/// `None` without a member. Hidden (off-current) members count exactly like
/// current ones — retained layouts report occupancy after a native switch
/// away.
pub fn summarize_spaces(
    spaces: &[u64],
    members: &[MemberView],
    frontmost_pid: Option<u32>,
) -> Vec<(SpaceOccupancy, Option<String>)> {
    spaces
        .iter()
        .map(|sid| {
            let mut occupied = false;
            let mut unknown = false;
            let mut candidates: Vec<(u32, u32, String)> = Vec::new();
            for m in members {
                let window = crate::mc_probe::WindowMember {
                    wid: m.wid,
                    pid: m.pid,
                    bundle: m.bundle.clone(),
                    layer: m.layer,
                    onscreen: m.onscreen,
                    w: m.w,
                    h: m.h,
                    exe: m.exe.clone(),
                    exe_alias: m.exe_alias.clone(),
                    ax_windows_absent: m.ax_windows_absent,
                };
                let membership = m.spaces.as_ref().ok().map(Vec::as_slice);
                if crate::mc_probe::classify_window_full(&window, membership, spaces, *sid).0
                    == crate::mc_probe::WindowClass::Shell
                {
                    continue;
                }
                let homed = match &m.spaces {
                    Ok(homed) => homed,
                    Err(()) => {
                        // Unknown membership could sit on this Space:
                        // never claim empty past it.
                        unknown = true;
                        continue;
                    }
                };
                match crate::workspace_select::candidate_occupied(
                    m.wid, m.pid, m.w, m.h, homed, *sid,
                ) {
                    Ok(true) => {
                        occupied = true;
                        candidates.push((m.pid, m.wid, m.bundle.clone()));
                    }
                    Ok(false) => {}
                    // Zero-area/unreadable geometry is ambiguous, never an
                    // empty verdict (the `candidate_occupied` rule).
                    Err(_) => {
                        unknown = true;
                    }
                }
            }
            let occupancy = if occupied {
                SpaceOccupancy::Occupied
            } else if unknown {
                SpaceOccupancy::Unknown
            } else {
                SpaceOccupancy::Empty
            };
            candidates.sort();
            let representative = frontmost_pid
                .and_then(|pid| {
                    candidates
                        .iter()
                        .filter(|(cpid, _, _)| *cpid == pid)
                        .map(|(_, _, bundle)| bundle.clone())
                        .next()
                })
                .or_else(|| candidates.first().map(|(_, _, bundle)| bundle.clone()));
            (occupancy, representative)
        })
        .collect()
}

/// Live occupancy scan for one native-order user row: one full CG + SLS
/// membership enumeration plus the frontmost PID (plain IDs only), through
/// the pure [`summarize_spaces`]. Read-only (CG/SLS/LaunchServices reads,
/// no AX, no writes). An unreadable enumeration or user set degrades every
/// row to `Unknown` — never to `Empty` — so the indicator withholds the
/// empty verdict instead of claiming it.
pub(crate) fn scan_space_state(
    spaces: &[u64],
) -> Result<Vec<(SpaceOccupancy, Option<String>)>, String> {
    let members = (|| {
        let user = crate::mc_observe::fresh_user_spaces().map_err(|e| e.to_string())?;
        let live = crate::mc_observe::enumerate_window_members().map_err(|e| e.to_string())?;
        // The shell rule needs the queried Space inside the user set; the
        // row already reads user-typed, and `user` proves it fresh.
        for sid in spaces {
            if !user.contains(sid) {
                return Err(format!(
                    "Space {sid} left the fresh user set; occupancy unknown"
                ));
            }
        }
        Ok::<Vec<MemberView>, String>(
            live.into_iter()
                .map(|m| MemberView {
                    wid: m.wid,
                    pid: m.pid,
                    bundle: m.bundle,
                    layer: m.layer,
                    onscreen: m.onscreen,
                    w: m.w,
                    h: m.h,
                    exe: m.exe,
                    exe_alias: m.exe_alias,
                    ax_windows_absent: m.ax_windows_absent,
                    spaces: m.spaces.map_err(|_| ()),
                })
                .collect(),
        )
    })();
    match members {
        Ok(members) => {
            let frontmost = crate::ffi::frontmost_app()
                .map(|(pid, _)| pid as u32)
                .filter(|pid| *pid > 1);
            Ok(summarize_spaces(spaces, &members, frontmost))
        }
        Err(_) => Ok(spaces
            .iter()
            .map(|_| (SpaceOccupancy::Unknown, None))
            .collect()),
    }
}

/// Read-only status dump for the `workspace-indicator-status` fixture: the
/// fresh single-display user row plus per-row occupancy over one live
/// scan. No UI is created, nothing is written. Counts and ordinals only —
/// no bundle IDs, no titles, no paths.
///
/// Explicitly live-scan evidence, NOT retained-state evidence: this reads
/// one CG/SLS enumeration directly (the production indicator instead
/// renders the engine's retained domains via [`summarize_retained`]).
/// Off-scope staleness and duplicate reads are fixture-accepted here and
/// must never be quoted as the indicator's live occupancy.
pub fn run_status() -> Result<String, (i32, String)> {
    let display_count = crate::workspace_select::fresh_display_count().map_err(|e| (1, e))?;
    if display_count != 1 {
        return Err((
            1,
            serde_json::json!({
                "action": "workspace-indicator-status",
                "display_count": display_count,
                "refused": format!("expected exactly one native display, found {display_count}; refusing ambiguous attribution"),
            })
            .to_string(),
        ));
    }
    let row = crate::workspace_select::fresh_user_row(0).map_err(|e| (1, e))?;
    let state = scan_space_state(&row.spaces).map_err(|e| (1, e))?;
    let rows: Vec<serde_json::Value> = row
        .spaces
        .iter()
        .enumerate()
        .map(|(index, sid)| {
            let position = index + 1;
            let (occupancy, representative) = &state[index];
            serde_json::json!({
                "position": position,
                "current": *sid == row.current,
                "occupancy": format!("{occupancy:?}").to_lowercase(),
                "selectable": position <= 9,
                "representative_present": representative.is_some(),
            })
        })
        .collect();
    Ok(serde_json::json!({
        "action": "workspace-indicator-status",
        "display_count": display_count,
        "space_count": row.spaces.len(),
        "current_position": row.spaces.iter().position(|s| *s == row.current).map(|p| p + 1),
        "rows": rows,
        "note": "read-only live CG/SLS scan evidence (not retained engine state); no status item created, no writes, no titles/bundles/paths",
    })
    .to_string())
}

// -- Retained-domain occupancy summary (pure, production path) ---------------

/// One engine-retained domain's managed membership for the occupancy
/// summary: the native Space plus its exactly-homed retained `(pid, wid)`
/// members (the same homing the engine plans from — current and hidden
/// alike). No titles, no bundles, no paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetainedDomainState {
    pub sid: u64,
    pub members: Vec<(u32, u32)>,
}

/// Summarize occupancy plus the representative member over the retained
/// engine domains for every Space in `spaces` (native order in, native
/// order out). Managed windows only: a Space reads `Occupied` on a
/// non-empty retained membership, `Empty` on a proven-known-but-memberless
/// domain, and `Unknown` whenever completeness is unproven — no report
/// (`complete == false`), or a Space the report never names (never claim
/// empty past a coverage gap). The representative member is deterministic:
/// the frontmost PID's member wins when it sits on the Space, else the
/// lowest `(pid, wid)` member; `None` without a member. Callers map the
/// representative PID to a bundle ID for the icons flag (never logged).
pub fn summarize_retained(
    spaces: &[u64],
    domains: &[RetainedDomainState],
    complete: bool,
    frontmost_pid: Option<u32>,
) -> Vec<(SpaceOccupancy, Option<(u32, u32)>)> {
    spaces
        .iter()
        .map(|sid| {
            if !complete {
                return (SpaceOccupancy::Unknown, None);
            }
            let Some(domain) = domains.iter().find(|d| d.sid == *sid) else {
                // The report never named this Space: coverage gap, never
                // an empty verdict.
                return (SpaceOccupancy::Unknown, None);
            };
            if domain.members.is_empty() {
                return (SpaceOccupancy::Empty, None);
            }
            let mut members = domain.members.clone();
            members.sort();
            let representative = frontmost_pid
                .and_then(|pid| {
                    members
                        .iter()
                        .filter(|(mpid, _)| *mpid == pid)
                        .map(|(_, wid)| (pid, *wid))
                        .next()
                })
                .or_else(|| members.first().copied());
            (SpaceOccupancy::Occupied, representative)
        })
        .collect()
}

/// Miniature band height in AppKit points: when any Space paints pager
/// miniatures, the fixed 22pt indicator image reserves this band along its
/// bottom edge and the numbers share the remaining height; with no
/// miniatures anywhere the numbers use the full item height. Single source
/// of truth for the native draw and the pager miniature band layout below.
pub const MINIATURE_BAND_H: f64 = 8.0;

/// Fixed-width glyph shown for one unhomed fullscreen slot. The slot is
/// not a Desktop and carries no ordinal (so no ordinal cap applies); the
/// menu mirror, tooltips, and accessibility label carry the contextual
/// `Fullscreen Space` wording instead.
pub const FULLSCREEN_SLOT_GLYPH: &str = "⛶";

/// Contextual naming for an unhomed fullscreen slot in the menu mirror,
/// tooltips, and the accessibility label.
pub const FULLSCREEN_SLOT_LABEL: &str = "Fullscreen Space";

/// Render title for one unhomed fullscreen slot segment (fixed-width
/// glyph; never an ordinal, never Desktop-N, never a currency mark).
#[must_use]
pub fn fullscreen_segment_title() -> String {
    FULLSCREEN_SLOT_GLYPH.to_owned()
}

/// User-facing tooltip for one unhomed fullscreen slot, mirroring the
/// contextual label plus the current/unavailable treatment.
#[must_use]
pub fn fullscreen_segment_tooltip(current: bool, enabled: bool) -> String {
    let mut tip = FULLSCREEN_SLOT_LABEL.to_owned();
    if current {
        // The current surface is already there: clicking it is a benign
        // no-op, so no missing-route wording may suggest it is broken.
        tip.push_str(", current");
    } else if !enabled {
        tip.push_str(", no armed select route");
    }
    tip
}

/// Segment column width in AppKit points: compact for bare ordinals, wider
/// with a representative icon or a wide (`10+`-position or `?`-suffixed)
/// title. Single source of truth: the native rebuild and the pager band
/// layout share this, so the drawable rects always match the drawn column.
#[must_use]
pub const fn segment_column_width(has_icon: bool, wide: bool) -> f64 {
    let base = if has_icon { 44.0 } else { 26.0 };
    if wide { base + 8.0 } else { base }
}

/// Rendered title for one segment button (and its mirror menu item):
/// the 1-based ordinal with an explicit `'?'` suffix if and only if
/// occupancy is Unknown. The suffix is the honest Unknown marker: the
/// native render sets no label colour, and a current-plus-Unknown segment
/// is otherwise pixel-identical to current-plus-Occupied (bordered bezel
/// plus bold in both), so the tooltip word alone is not enough. Icons
/// never replace the number; the suffix rides the number.
#[must_use]
pub fn segment_title(position: usize, occupancy: SpaceOccupancy) -> String {
    match occupancy {
        SpaceOccupancy::Unknown => format!("{position}?"),
        SpaceOccupancy::Occupied | SpaceOccupancy::Empty => position.to_string(),
    }
}

/// User-facing tooltip for one rendered segment, doubling as the
/// machine-readable appearance contract fixtures parse back: plain ordinal
/// plus occupancy word plus flags. Positions past the armed range name the
/// missing route instead of silently disabling.
#[must_use]
pub fn segment_tooltip(
    position: usize,
    occupancy: SpaceOccupancy,
    current: bool,
    enabled: bool,
) -> String {
    let occupancy_word = match occupancy {
        SpaceOccupancy::Occupied => "occupied",
        SpaceOccupancy::Empty => "empty",
        SpaceOccupancy::Unknown => "unknown",
    };
    let mut tip = format!("Space {position}: {occupancy_word}");
    if current {
        tip.push_str(", current");
    }
    if !enabled {
        tip.push_str(", no armed select route");
    }
    tip
}

// -- Shared status-image geometry --------------------------------------------

/// One drawn status-image column in item-local AppKit points. `position`
/// is the 1-based clickable slot the painted pixel and the hit test both
/// name (`None` for a native group divider, which advances `start` without
/// ever becoming a target).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlotColumn {
    pub position: Option<usize>,
    pub start: f64,
    pub width: f64,
}

impl SlotColumn {
    /// Right edge in item-local points.
    #[must_use]
    pub fn end(self) -> f64 {
        self.start + self.width
    }
}

/// Resolve ordered `(slot position, width)` columns into item-local spans
/// in one pass. The status image renderer and the click hit test consume
/// this SAME vector, so a painted number and its target can never drift.
/// Non-finite or negative widths collapse to zero instead of corrupting
/// every later offset.
#[must_use]
pub fn slot_columns(columns: &[(Option<usize>, f64)]) -> Vec<SlotColumn> {
    let mut start = 0.0;
    let mut out = Vec::with_capacity(columns.len());
    for (position, width) in columns {
        let width = if width.is_finite() {
            width.max(0.0)
        } else {
            0.0
        };
        out.push(SlotColumn {
            position: *position,
            start,
            width,
        });
        start += width;
    }
    out
}

/// Total drawn width of a resolved column list (item length).
#[must_use]
pub fn slot_columns_width(columns: &[SlotColumn]) -> f64 {
    columns.last().map_or(0.0, |column| column.end())
}

/// Hit-test the rendered status image at item-local `x`, returning the
/// matching column INDEX. Only clickable columns participate: group
/// dividers and everything outside the image are "no target" (never a
/// neighbouring row). The upper bound is inclusive and the first match
/// wins, matching the verified WhichSpace v1.5.0
/// `StatusBarLayout.slot(at:)` rule (`x >= start && x <= start + width`),
/// so an exact shared edge resolves to the left slot. Non-finite input
/// refuses.
#[must_use]
pub fn slot_index_at_x(columns: &[SlotColumn], x: f64) -> Option<usize> {
    if !x.is_finite() {
        return None;
    }
    columns
        .iter()
        .position(|column| column.position.is_some() && x >= column.start && x <= column.end())
}

/// Hit-test the rendered status image at item-local `x` (the matched
/// column), or `None` for a divider gap, empty input, or out-of-image x.
#[must_use]
pub fn slot_at_x(columns: &[SlotColumn], x: f64) -> Option<SlotColumn> {
    slot_index_at_x(columns, x).map(|index| columns[index])
}

/// One rendered slot's accessibility facts for the status button label.
/// `group` is the 1-based display-group ordinal in arrangement order (the
/// same group the image separates), never a private output identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessibleSlot {
    pub group: usize,
    pub ordinal: usize,
    pub occupancy: SpaceOccupancy,
    pub current: bool,
    pub enabled: bool,
    /// True for one unhomed fullscreen slot: named contextually, never by
    /// an ordinal (the slot is not a Desktop).
    pub fullscreen: bool,
}

/// Truthful status-button accessibility description: every rendered
/// workspace with its own group, ordinal, occupancy verdict, current
/// marker and whether a select route is armed. The image itself paints no
/// text for accessibility clients, so this label is the only honest
/// description; empty slots produce an empty string (the caller clears the
/// label instead of inventing a workspace).
#[must_use]
pub fn indicator_accessibility_description(slots: &[AccessibleSlot]) -> String {
    if slots.is_empty() {
        return String::new();
    }
    let groups = slots.iter().map(|slot| slot.group).max().unwrap_or(1);
    let mut out = String::from("OmniTiler workspaces");
    if groups > 1 {
        out.push_str(&format!(", {groups} display groups"));
    }
    out.push('.');
    let mut index = 0;
    while index < slots.len() {
        let group = slots[index].group;
        if groups > 1 {
            out.push_str(&format!(" Group {group}:"));
        }
        let mut first = true;
        while index < slots.len() && slots[index].group == group {
            let slot = slots[index];
            out.push_str(if first {
                if slot.fullscreen {
                    " Fullscreen Space"
                } else {
                    " workspace "
                }
            } else if slot.fullscreen {
                "; Fullscreen Space"
            } else {
                "; workspace "
            });
            first = false;
            if !slot.fullscreen {
                out.push_str(&slot.ordinal.to_string());
            }
            if slot.current {
                out.push_str(", current");
            }
            // A fullscreen Space carries no occupancy verdict: it is a
            // physical surface, not a Desktop ring slot.
            if !slot.fullscreen {
                out.push_str(match slot.occupancy {
                    SpaceOccupancy::Occupied => ", occupied",
                    SpaceOccupancy::Empty => ", empty",
                    SpaceOccupancy::Unknown => ", unknown",
                });
            }
            // A current fullscreen slot is the surface already on screen:
            // its click is a benign no-op, never unavailable copy.
            if !slot.enabled && !(slot.fullscreen && slot.current) {
                out.push_str(", unavailable");
            }
            index += 1;
        }
        out.push('.');
    }
    out
}

// -- Driver (pure production-path state machine) -----------------------------

/// Outcome of offering one fresh projection to the driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverApply {
    /// Stored as the new current render; carries the fresh UI generation
    /// every segment click from this render must bind.
    Applied(u64),
    /// Identical to the cached render: the native item stays untouched.
    Duplicate,
    /// The driver is disarmed (off mode): nothing is stored, no native
    /// item may exist.
    Disarmed,
}

/// What one indicator tick may do with the native status item from the
/// consumed-accepted capture identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorCaptureVerdict {
    /// Apply the projected render from one coherent accepted capture.
    /// Before settlement this requires a COMPLETE inventory; after the
    /// bounded startup deadline a coherent incomplete capture also paints
    /// truthful `Unknown`, as does any coherent capture once settled.
    /// A missing or torn capture identity never paints.
    Paint,
    /// No coherent accepted capture describes this topology, or (before
    /// settlement) a coherent capture whose inventory is incomplete and
    /// the deadline has not passed: publish nothing instead of flashing a
    /// transient unknown/mixed render.
    Defer,
    /// Settled but the occupancy, pager, and live topology do not name the
    /// same accepted capture: keep any existing item painted, disarm its
    /// inputs, and wait for the matching accepted paint.
    Hold,
    /// The live topology itself is provably unreportable (no display row
    /// retains a Space) and no coherent capture describes it: hide
    /// the stale item instead of holding a dead one forever. This is
    /// stable loss, not a transient join lag.
    Hide,
}

/// Bounded startup settlement: startup defers coherent but incomplete
/// captures for at most this long (a few cadence periods past the normal
/// first accepted reply), then paints their truthful steady-state rows.
/// Without the bound a single hung/AX-untrusted scoped app, a skipped
/// display, or an unreadable Space would keep `inventory_complete` false
/// for the whole session and the menu-bar item would never appear. After
/// the deadline an incomplete COHERENT capture contributes no retained
/// occupancy: available workspace rows show `Unknown`, never fabricated
/// empty; a missing or torn capture still defers (or holds when settled).
pub const STARTUP_SETTLEMENT_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

/// Live topology evidence available to one capture decision: does any
/// display row contain a Space the core retains as a domain (which yields a
/// reportable occupancy report), or do all rows contain only Spaces the core
/// omits? A display whose current Space is fullscreen can still retain a
/// user or hidden Space in its row, and that topology is reportable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorTopologyEvidence {
    /// At least one display row holds a retainable Space (proven user or
    /// homed-but-unreadable hidden): the core derives an occupancy domain.
    Reportable,
    /// Every row holds only proven non-user Spaces (the core omits them).
    Unreportable,
    /// Rows or Space types are missing/mixed: no proof either way.
    Unknown,
}

/// Classify the live native rows with the same typed Space read the
/// projection uses: every display must prove a current Space typed user
/// or fullscreen, otherwise the topology is unknown (never guessed). The
/// retain/omit test then mirrors [`crate::runtime_types::NativeContext::derive`]:
/// a homed Space is retained unless its type reads proven non-user, while an
/// unreadable Space is retained hidden. Any such Space on any display makes
/// the topology reportable, even when that display's current Space is
/// fullscreen; an all-fullscreen current set with only omitted Spaces is a
/// known, legitimate empty desktop set.
#[must_use]
pub fn indicator_topology_evidence(
    rows: &[crate::ffi::SlsDisplayRow],
    space_type: &dyn Fn(u64) -> Option<crate::ffi::SlsSpaceType>,
) -> IndicatorTopologyEvidence {
    if rows.is_empty() {
        return IndicatorTopologyEvidence::Unknown;
    }
    let mut reportable = false;
    for row in rows {
        let Some(current) = row.current else {
            return IndicatorTopologyEvidence::Unknown;
        };
        match space_type(current) {
            // Derive retains a user current even when it is absent from
            // the homed row.
            Some(crate::ffi::SlsSpaceType::User) => reportable = true,
            Some(crate::ffi::SlsSpaceType::Fullscreen) => {}
            _ => return IndicatorTopologyEvidence::Unknown,
        }
        if !reportable {
            // Derive retains a homed Space unless it is proven non-user.
            // The current SID was already proved fullscreen.
            reportable = row.spaces.iter().any(|&sid| {
                sid != current
                    && matches!(space_type(sid), None | Some(crate::ffi::SlsSpaceType::User))
            });
        }
    }
    if reportable {
        IndicatorTopologyEvidence::Reportable
    } else {
        IndicatorTopologyEvidence::Unreportable
    }
}

/// Decide whether one tick may paint from the capture identity its three
/// inputs carry plus the live topology evidence. Coherence means the
/// occupancy report and the pager snapshot were stamped from the same
/// consumed accepted reply (equal provenance) and that reply observed
/// exactly the live topology revision. Completeness is the report's own
/// inventory proof, never an `Unknown` count: a complete capture may lack
/// a domain and still paint.
///
/// A coherent capture is required for every paint; the deadline only
/// relaxes its completeness, never its identity. Settled torn captures hold
/// the live item. An unreportable live topology with no coherent capture is
/// stable loss, not join lag: the core builds no report for a display whose
/// only Spaces are proven non-user, so holding the previous item would leave
/// a stale, dead status item forever. Hide it; the next reportable topology
/// paints normally.
#[must_use]
pub fn decide_indicator_capture(
    settled: bool,
    report: Option<&crate::runtime::WorkspaceOccupancyReport>,
    render: Option<&crate::runtime::IndicatorCaptureProvenance>,
    live_revision: u64,
    topology: IndicatorTopologyEvidence,
    startup_expired: bool,
) -> IndicatorCaptureVerdict {
    let coherent = report.zip(render).and_then(|(report, render)| {
        let provenance = report.provenance.as_ref()?;
        (provenance == render
            && provenance.topology_revision == Some(live_revision)
            && report.context_present
            && report.context_revision == live_revision)
            .then_some(provenance)
    });
    if coherent.is_none() && topology == IndicatorTopologyEvidence::Unreportable {
        return IndicatorCaptureVerdict::Hide;
    }
    let Some(provenance) = coherent else {
        // The deadline relaxes completeness, never capture identity: a
        // missing, stale, or torn pair never yields occupancy evidence.
        return if settled {
            IndicatorCaptureVerdict::Hold
        } else {
            IndicatorCaptureVerdict::Defer
        };
    };
    if settled || provenance.inventory_complete || startup_expired {
        IndicatorCaptureVerdict::Paint
    } else {
        IndicatorCaptureVerdict::Defer
    }
}

/// Pure menu-bar indicator driver: the production tick/teardown/click
/// pipeline without any AppKit. The tile controller owns one and delegates
/// every state decision here, so the dedup, lifecycle, and identity rules
/// below are offline-testable and the native shell stays a thin applier.
///
/// The dedup key is the projection PLUS the trailing action slot (slot
/// presence plus its occupancy) PLUS the pager miniature rows (per-SID
/// drawable miniatures with their resolved colours): a pager-only change
/// (focus move, highlight/accent change) with identical rows still applies
/// — otherwise the miniatures would go stale while the rows dedup. Pager-
/// only applies keep the SAME generation (no new clickable render), so
/// queued clicks stay valid across a focus move: only a changed projection
/// or trailing slot advances the generation and orphans queued bindings.
///
/// Generations are monotonic per applied render (never reset, not even by
/// [`IndicatorDriver::teardown`]): a click rendered before a teardown or a
/// rebuild carries an older generation and
/// [`resolve_click`] refuses it — queued clicks can never outlive their
/// render.
#[derive(Debug, Clone)]
pub struct IndicatorDriver {
    armed: bool,
    generation: u64,
    last: Option<IndicatorProjection>,
    last_trailing: Option<(TrailingSlot, SpaceOccupancy)>,
    last_pager: Vec<(usize, Vec<crate::pager::MiniatureDraw>)>,
    last_accent: Option<crate::active_border::SystemAccent>,
    last_revision: Option<u64>,
    last_observations: u64,
    /// Indicator revision of the applied reply the cached render was built
    /// from: the change trigger that repaints a toggle reply's checkmark
    /// before any topology/observation tick moves.
    last_indicator_revision: Option<u64>,
    /// Core generation of the applied reply the cached render was built
    /// from: the drain refuses any click whose render-time core
    /// generation no longer matches the coherent latest reply (same rule
    /// as the UI generation, but for core-side moves the native revision
    /// cannot see).
    last_core_generation: String,
    /// True once a coherent accepted COMPLETE inventory capture reached a
    /// paint: startup gating ends there, never on an occupancy `Unknown`
    /// count. Monotonic across teardown (a safety hide after startup does
    /// not restart gating), so a later coherent incomplete capture paints
    /// truthful `Unknown`.
    settled: bool,
    updates: u64,
    clicks: u64,
    toggles: u64,
}

impl IndicatorDriver {
    /// New driver: armed unless the mode is off (off mode never renders,
    /// never queues, never dispatches).
    pub fn new(mode: IndicatorMode) -> Self {
        Self {
            armed: mode != IndicatorMode::Off,
            generation: 0,
            last: None,
            last_trailing: None,
            last_pager: Vec::new(),
            last_accent: None,
            last_revision: None,
            last_observations: 0,
            last_indicator_revision: None,
            last_core_generation: String::new(),
            settled: false,
            updates: 0,
            clicks: 0,
            toggles: 0,
        }
    }

    /// Whether the controller may render and drain at all.
    #[must_use]
    pub const fn armed(&self) -> bool {
        self.armed
    }

    /// Whether startup gating already ended on a coherent accepted complete
    /// inventory capture. Monotonic: teardown keeps it (a later safety hide
    /// never restarts startup suppression).
    #[must_use]
    pub const fn settled(&self) -> bool {
        self.settled
    }

    /// End startup gating: one coherent accepted complete inventory capture
    /// has reached a paint. Idempotent.
    pub fn mark_settled(&mut self) {
        self.settled = true;
    }

    /// Current UI generation: every segment rendered from the latest
    /// applied projection binds this; older queued clicks refuse.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Cached render (the clicks drain against this).
    #[must_use]
    pub fn last(&self) -> Option<&IndicatorProjection> {
        self.last.as_ref()
    }

    /// Cached trailing slot the clicks drain against (`None` when the last
    /// applied render offered no extra slot).
    #[must_use]
    pub const fn last_trailing(&self) -> Option<(TrailingSlot, SpaceOccupancy)> {
        self.last_trailing
    }

    /// Cached pager miniature rows the native surface draws
    /// (`(row position, drawable miniatures)` per rendered row, empty
    /// without pager content). Keyed by the unique render slot (position),
    /// never by inferred native slot, so skewed core/native orders and
    /// grouped multi-display renders paint exactly. Pager-only
    /// changes repaint without advancing the generation, so queued clicks
    /// stay valid across a focus move.
    #[must_use]
    pub fn last_pager(&self) -> &[(usize, Vec<crate::pager::MiniatureDraw>)] {
        &self.last_pager
    }

    /// Record the core generation the current tick's coherent snapshot
    /// came from (call on every computed tick, applied or duplicate, so
    /// the drain's fence names the render's reply even across
    /// pager-only repaints that keep the clickable generation).
    pub fn note_core_generation(&mut self, core_generation: &str) {
        if self.armed {
            self.last_core_generation = core_generation.to_owned();
        }
    }

    /// Core generation the cached render was built from (empty before the
    /// first core-backed tick; the drain refuses core-row clicks then).
    #[must_use]
    pub fn last_core_generation(&self) -> &str {
        &self.last_core_generation
    }

    /// Applied native pushes (visible renders only).
    #[must_use]
    pub const fn updates(&self) -> u64 {
        self.updates
    }

    /// Accepted click submissions through the guarded lane.
    #[must_use]
    pub const fn clicks(&self) -> u64 {
        self.clicks
    }

    /// Accepted tiling-toggle submissions through the guarded lane.
    #[must_use]
    pub const fn toggles(&self) -> u64 {
        self.toggles
    }

    /// Whether a fresh snapshot revision / engine observation count pair
    /// plus the live system accent requires a projection rebuild: only a
    /// moved revision, a published observation, a changed accent, an
    /// advanced indicator revision, or an empty cache rebuilds — never a
    /// blind per-cadence poll. The accent rides the trigger (settings
    /// cannot change at runtime, but the live accent can) so a
    /// resolved-colour change repaints even on a steady snapshot. Pager
    /// content itself (focus moves, reply updates) arrives with
    /// observations and dedups inside [`apply`]. Disarmed drivers never
    /// rebuild. This legacy shape pins indicator revision `0` so existing
    /// callers keep their edge trigger unchanged.
    #[must_use]
    pub fn needs_tick(
        &self,
        revision: u64,
        observations: u64,
        accent: Option<crate::active_border::SystemAccent>,
    ) -> bool {
        self.needs_tick_with_revision(revision, observations, accent, 0)
    }

    /// [`needs_tick`] plus the applied-reply indicator revision: a moved
    /// revision repaints even on a steady topology/observation pair, so a
    /// toggle reply refreshes the checkmark on its own reply instead of
    /// waiting for the next native tick.
    #[must_use]
    pub fn needs_tick_with_revision(
        &self,
        revision: u64,
        observations: u64,
        accent: Option<crate::active_border::SystemAccent>,
        indicator_revision: u64,
    ) -> bool {
        if !self.armed {
            return false;
        }
        self.last.is_none()
            || self.last_revision.is_some_and(|r| r != revision)
            || self.last_observations != observations
            || self.last_accent != accent
            || self
                .last_indicator_revision
                .is_some_and(|r| r != indicator_revision)
    }

    /// Record that a rebuild was computed at `revision`/`observations`
    /// (call on every computed tick, applied or duplicate, so the trigger
    /// stays edge-driven). Returns the apply verdict: changed projections
    /// or trailing slots advance the generation, identical ones with changed
    /// pager rows apply under the SAME generation (the clickable render is
    /// unchanged, so queued clicks stay valid across a focus or colour
    /// move), fully identical ones stay untouched, hidden projections store
    /// without counting a visible update, and disarmed drivers store
    /// nothing. The trailing slot rides the dedup key with the projection
    /// (see the struct docs): a slot-only change applies with a new
    /// generation. This legacy shape pins indicator revision `0`.
    pub fn apply(
        &mut self,
        projection: IndicatorProjection,
        trailing: Option<(TrailingSlot, SpaceOccupancy)>,
        pager: Vec<(usize, Vec<crate::pager::MiniatureDraw>)>,
        revision: u64,
        observations: u64,
        accent: Option<crate::active_border::SystemAccent>,
    ) -> DriverApply {
        self.apply_with_revision(
            projection,
            trailing,
            pager,
            revision,
            observations,
            accent,
            0,
        )
    }

    /// [`apply`] plus the applied-reply indicator revision: recorded
    /// before the dedup comparison so a desires/pager change that leaves
    /// the visible projection identical does not retrigger every tick
    /// (the trigger compares the last APPLIED revision, not the last
    /// computing one).
    ///
    /// An otherwise identical render whose topology revision moved still
    /// applies under the SAME generation: every rendered segment binds the
    /// revision it was built at as its click freshness fence, so a moved
    /// revision needs a native rebuild (re-anchor) or the visually
    /// unchanged rows would keep refusing clicks against the old anchor.
    /// The clickable content is unchanged, so the generation does not
    /// advance; a click queued before the move still refuses on the
    /// revision fence, which names real topology drift.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_with_revision(
        &mut self,
        projection: IndicatorProjection,
        trailing: Option<(TrailingSlot, SpaceOccupancy)>,
        pager: Vec<(usize, Vec<crate::pager::MiniatureDraw>)>,
        revision: u64,
        observations: u64,
        accent: Option<crate::active_border::SystemAccent>,
        indicator_revision: u64,
    ) -> DriverApply {
        if !self.armed {
            return DriverApply::Disarmed;
        }
        let prior_revision = self.last_revision;
        self.last_revision = Some(revision);
        self.last_observations = observations;
        self.last_accent = accent;
        self.last_indicator_revision = Some(indicator_revision);
        if self.last.as_ref() == Some(&projection) && self.last_trailing == trailing {
            if self.last_pager == pager && prior_revision == Some(revision) {
                return DriverApply::Duplicate;
            }
            self.last_pager = pager;
            if projection.visible {
                self.updates += 1;
            }
            return DriverApply::Applied(self.generation);
        }
        self.generation += 1;
        let visible = projection.visible;
        self.last = Some(projection);
        self.last_trailing = trailing;
        self.last_pager = pager;
        if visible {
            self.updates += 1;
        }
        DriverApply::Applied(self.generation)
    }

    /// Lifecycle/gate teardown (lock, lock screen, stale topology,
    /// shutdown): forget the cached render so the next good snapshot
    /// refreshes from scratch. The generation is NOT reset, so clicks
    /// queued before the teardown refuse as stale instead of dispatching
    /// under an unsafe context; the caller drops the queued payloads
    /// without dispatching.
    pub fn teardown(&mut self) {
        self.last = None;
        self.last_trailing = None;
        self.last_pager = Vec::new();
        self.last_accent = None;
        self.last_indicator_revision = None;
        self.last_core_generation = String::new();
    }

    /// Record one accepted click submission (guarded-lane `Accepted` only;
    /// refusals and discards never count).
    pub fn click_submitted(&mut self) {
        self.clicks += 1;
    }

    /// Record one accepted tiling-toggle submission (guarded-lane
    /// `Accepted` only; refusals and discards never count).
    pub fn toggle_submitted(&mut self) {
        self.toggles += 1;
    }
}

/// Controller-level indicator state: the pure [`IndicatorDriver`] plus the
/// disarmed latch and the bounded startup clock. The native guard delegates
/// every admission decision here, so the `R1 → R2 (Hold/disarm) → R1
/// (re-arm)` sequence and the startup-settlement deadline stay offline
/// testable without AppKit. The latch belongs here (not only in the guard)
/// because it is state-machine truth: a disarmed item must schedule a tick
/// even when the topology revision reverts to the render's own revision
/// and the driver's content trigger stays quiet.
#[derive(Debug, Clone)]
pub struct IndicatorController {
    driver: IndicatorDriver,
    inputs_disarmed: bool,
    startup_started: std::time::Instant,
    startup_deadline: std::time::Duration,
}

impl IndicatorController {
    /// Production controller with the documented bounded startup
    /// settlement.
    pub fn new(mode: IndicatorMode) -> Self {
        Self::with_startup_deadline(mode, STARTUP_SETTLEMENT_DEADLINE)
    }

    /// Explicit startup deadline (production passes
    /// [`STARTUP_SETTLEMENT_DEADLINE`]; tests pass zero to exercise the
    /// expired steady state or a long value to exercise startup gating).
    pub fn with_startup_deadline(
        mode: IndicatorMode,
        startup_deadline: std::time::Duration,
    ) -> Self {
        Self {
            driver: IndicatorDriver::new(mode),
            inputs_disarmed: false,
            startup_started: std::time::Instant::now(),
            startup_deadline,
        }
    }

    #[must_use]
    pub fn driver(&self) -> &IndicatorDriver {
        &self.driver
    }

    pub fn driver_mut(&mut self) -> &mut IndicatorDriver {
        &mut self.driver
    }

    #[must_use]
    pub fn armed(&self) -> bool {
        self.driver.armed()
    }

    #[must_use]
    pub fn updates(&self) -> u64 {
        self.driver.updates()
    }

    #[must_use]
    pub fn clicks(&self) -> u64 {
        self.driver.clicks()
    }

    /// True while a mixed-capture hold left the existing status item
    /// painted but disarmed; the matching coherent capture re-arms it even
    /// when its render dedups.
    #[must_use]
    pub const fn inputs_disarmed(&self) -> bool {
        self.inputs_disarmed
    }

    pub fn disarm(&mut self) {
        self.inputs_disarmed = true;
    }

    pub fn rearm(&mut self) {
        self.inputs_disarmed = false;
    }

    /// Whether this tick must run: a disarmed item always schedules one
    /// (it needs the matching coherent capture to re-arm, even after the
    /// topology reverted to the cached render's own revision).
    #[must_use]
    pub fn needs_tick(
        &self,
        revision: u64,
        observations: u64,
        accent: Option<crate::active_border::SystemAccent>,
        indicator_revision: u64,
    ) -> bool {
        self.inputs_disarmed
            || self.driver.needs_tick_with_revision(
                revision,
                observations,
                accent,
                indicator_revision,
            )
    }

    /// Whether the bounded startup settlement deadline has passed.
    #[must_use]
    pub fn startup_expired(&self) -> bool {
        self.startup_started.elapsed() >= self.startup_deadline
    }

    /// One capture verdict over the driver's settlement state plus the
    /// live topology evidence and the startup deadline.
    #[must_use]
    pub fn capture_verdict(
        &self,
        report: Option<&crate::runtime::WorkspaceOccupancyReport>,
        render: Option<&crate::runtime::IndicatorCaptureProvenance>,
        live_revision: u64,
        topology: IndicatorTopologyEvidence,
    ) -> IndicatorCaptureVerdict {
        decide_indicator_capture(
            self.driver.settled(),
            report,
            render,
            live_revision,
            topology,
            self.startup_expired(),
        )
    }

    /// Apply one computed render. A successful apply is the re-arm point
    /// for an item a held capture disarmed.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_with_revision(
        &mut self,
        projection: IndicatorProjection,
        trailing: Option<(TrailingSlot, SpaceOccupancy)>,
        pager: Vec<(usize, Vec<crate::pager::MiniatureDraw>)>,
        revision: u64,
        observations: u64,
        accent: Option<crate::active_border::SystemAccent>,
        indicator_revision: u64,
    ) -> DriverApply {
        let apply = self.driver.apply_with_revision(
            projection,
            trailing,
            pager,
            revision,
            observations,
            accent,
            indicator_revision,
        );
        if matches!(apply, DriverApply::Applied(_)) {
            self.inputs_disarmed = false;
        }
        apply
    }

    /// Whether a duplicate apply must still re-arm the surviving item: a
    /// held mixed capture disarmed it, and the matching capture left the
    /// render identical, so the native handle needs the explicit rebuild
    /// push (the driver cache never went away).
    #[must_use]
    pub fn should_rearm_duplicate(&self) -> bool {
        self.inputs_disarmed
            && self
                .driver
                .last()
                .is_some_and(|projection| projection.visible)
    }

    /// Lifecycle/gate teardown: forget the cached render and the latch.
    pub fn teardown(&mut self) {
        self.driver.teardown();
        self.inputs_disarmed = false;
    }

    /// Native create/rebuild failure: forget the render so the next
    /// cadence retries from scratch. Queued clicks stay orphaned by the
    /// monotonic generation.
    pub fn forget_render(&mut self) {
        self.driver.teardown();
        self.inputs_disarmed = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_capability_notice_preserves_gate_reason() {
        assert!(native_capability_notice(Some(26)).is_none());
        assert!(native_capability_notice(Some(27)).is_none());
        for major in [Some(28), None] {
            let reason = crate::space_switch_edges::gesture_payload_allowed(major).unwrap_err();
            let notice = native_capability_notice(major).unwrap();
            assert!(notice.starts_with("Native workspaces unavailable on this macOS"));
            assert!(notice.contains(&reason));
            assert!(notice.contains(
                "Eligible existing Spaces can still be switched through Mission Control."
            ));
        }
    }

    fn occupancy(state: &[(SpaceOccupancy, Option<String>)]) -> Vec<SpaceOccupancy> {
        state.iter().map(|(o, _)| *o).collect()
    }

    fn member(wid: u32, pid: u32, bundle: &str, spaces: Result<Vec<u64>, ()>) -> MemberView {
        MemberView {
            wid,
            pid,
            bundle: bundle.to_owned(),
            layer: 0,
            onscreen: true,
            w: 480.0,
            h: 320.0,
            exe: None,
            exe_alias: None,
            ax_windows_absent: None,
            spaces,
        }
    }

    #[test]
    fn mode_parses_and_defaults_to_all() {
        assert_eq!(IndicatorMode::parse("all"), Ok(IndicatorMode::All));
        assert_eq!(IndicatorMode::parse("Current"), Ok(IndicatorMode::Current));
        assert_eq!(
            IndicatorMode::parse("current-only"),
            Ok(IndicatorMode::Current)
        );
        assert_eq!(IndicatorMode::parse("OFF"), Ok(IndicatorMode::Off));
        assert!(IndicatorMode::parse("numbers").is_err());
        assert!(IndicatorMode::parse("").is_err());
        assert_eq!(IndicatorMode::default(), IndicatorMode::All);
        assert_eq!(IndicatorMode::All.as_str(), "all");
        assert_eq!(IndicatorOptions::default().mode, IndicatorMode::All);
        assert!(!IndicatorOptions::default().icons);
    }

    #[test]
    fn cli_overrides_file_over_defaults() {
        let file = crate::dev_selection::WorkspaceIndicatorSettings {
            mode: Some(IndicatorMode::Current),
            icons: Some(true),
        };
        // Nothing explicit: file wins.
        let resolved = resolve_indicator_config(&IndicatorCli::default(), Some(&file)).unwrap();
        assert_eq!(
            resolved,
            IndicatorOptions {
                mode: IndicatorMode::Current,
                icons: true,
            }
        );
        // Explicit CLI wins per field.
        let cli = IndicatorCli {
            mode: Some(IndicatorMode::Off),
            icons: None,
        };
        let resolved = resolve_indicator_config(&cli, Some(&file)).unwrap();
        assert_eq!(
            resolved,
            IndicatorOptions {
                mode: IndicatorMode::Off,
                icons: true,
            }
        );
        // Nothing anywhere: all rows, no icons.
        let resolved = resolve_indicator_config(&IndicatorCli::default(), None).unwrap();
        assert_eq!(resolved, IndicatorOptions::default());
    }

    #[test]
    fn settings_section_parses_and_refuses_unknown_fields() {
        let settings: crate::dev_selection::DevSettings =
            serde_json::from_str(r#"{"workspace_indicator":{"mode":"current","icons":true}}"#)
                .expect("parses");
        let section = settings.workspace_indicator.as_ref().expect("section");
        assert_eq!(section.mode, Some(IndicatorMode::Current));
        assert_eq!(section.icons, Some(true));
        assert!(settings.validate().is_ok());
        assert!(
            serde_json::from_str::<crate::dev_selection::DevSettings>(
                r#"{"workspace_indicator":{"style":"fancy"}}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<crate::dev_selection::DevSettings>(
                r#"{"workspace_indicator":{"mode":"numbers"}}"#
            )
            .is_err()
        );
    }

    #[test]
    fn projection_preserves_native_order_with_current_title() {
        // Deliberately nonascending SIDs: order preserved, never sorted,
        // never current-first. Trailing empty included.
        let spaces = vec![20, 3, 41];
        let projection = project_indicator(
            &spaces,
            3,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Empty,
            &|_| None,
        )
        .unwrap();
        assert!(projection.visible);
        assert_eq!(
            projection.rows.iter().map(|r| r.sid).collect::<Vec<_>>(),
            spaces
        );
        assert_eq!(
            projection
                .rows
                .iter()
                .map(|r| r.position)
                .collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(projection.title, "2");
        assert_eq!(
            projection
                .rows
                .iter()
                .map(|r| r.current)
                .collect::<Vec<_>>(),
            vec![false, true, false]
        );
        assert!(projection.rows.iter().all(|r| r.selectable));
    }

    #[test]
    fn projection_marks_current_occupied_empty_unknown() {
        let spaces = vec![11, 12, 13, 14];
        let projection = project_indicator(
            &spaces,
            12,
            1,
            IndicatorMode::All,
            &|sid| match sid {
                11 => SpaceOccupancy::Occupied,
                12 => SpaceOccupancy::Occupied,
                13 => SpaceOccupancy::Empty,
                _ => SpaceOccupancy::Unknown,
            },
            &|_| None,
        )
        .unwrap();
        // Unknown (14) must not read empty: the verdict rides through
        // verbatim, never collapsed.
        assert_eq!(
            projection
                .rows
                .iter()
                .map(|r| r.occupancy)
                .collect::<Vec<_>>(),
            vec![
                SpaceOccupancy::Occupied,
                SpaceOccupancy::Occupied,
                SpaceOccupancy::Empty,
                SpaceOccupancy::Unknown,
            ]
        );
        assert_eq!(projection.title, "2");
    }

    #[test]
    fn projection_beyond_nine_shows_but_never_dispatches() {
        let spaces: Vec<u64> = (101..=112).collect();
        let projection = project_indicator(
            &spaces,
            101,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Empty,
            &|_| None,
        )
        .unwrap();
        assert_eq!(projection.rows.len(), 12);
        assert!(
            projection.rows[..9].iter().all(|r| r.selectable),
            "first nine dispatch"
        );
        assert!(
            projection.rows[9..].iter().all(|r| !r.selectable),
            "tenth-plus shown, never dispatched"
        );
        // Click mapping refuses past-nine with an explicit reason (no
        // silent wrong-Space select, no index-0 trailing confusion).
        let err = click_action(10, 110, &spaces).expect_err("past-nine refuses");
        assert!(err.contains("1..=9"), "{err}");
        assert!(click_action(0, 101, &spaces).is_err());
    }

    #[test]
    fn projection_current_only_off_and_multidisplay() {
        let spaces = vec![20, 3];
        let current_only = project_indicator(
            &spaces,
            3,
            1,
            IndicatorMode::Current,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
        )
        .unwrap();
        assert!(current_only.visible);
        assert_eq!(current_only.rows.len(), 1);
        assert_eq!(current_only.rows[0].sid, 3);
        assert_eq!(current_only.title, "2");
        let off = project_indicator(
            &spaces,
            3,
            1,
            IndicatorMode::Off,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
        )
        .unwrap();
        assert!(!off.visible);
        assert!(off.rows.is_empty());
        assert!(
            off.hidden_reason
                .as_deref()
                .is_some_and(|r| r.contains("configuration"))
        );
        // Zero or multiple displays hide with an explicit reason instead of
        // guessing attribution (the single-display restriction, rendered).
        for displays in [0, 2] {
            let hidden = project_indicator(
                &spaces,
                3,
                displays,
                IndicatorMode::All,
                &|_| SpaceOccupancy::Occupied,
                &|_| None,
            )
            .unwrap();
            assert!(!hidden.visible, "{displays} displays hide");
            assert!(
                hidden
                    .hidden_reason
                    .as_deref()
                    .is_some_and(|r| r.contains("exactly one native display")),
                "{hidden:?}"
            );
        }
    }

    #[test]
    fn projection_refuses_unprovable_rows() {
        let none = |_: u64| SpaceOccupancy::Empty;
        let no_rep = |_: u64| None;
        assert!(project_indicator(&[], 3, 1, IndicatorMode::All, &none, &no_rep).is_err());
        assert!(project_indicator(&[0, 3], 3, 1, IndicatorMode::All, &none, &no_rep).is_err());
        assert!(project_indicator(&[20, 3], 7, 1, IndicatorMode::All, &none, &no_rep).is_err());
        assert!(project_indicator(&[3, 3], 3, 1, IndicatorMode::All, &none, &no_rep).is_err());
    }

    #[test]
    fn click_mapping_needs_fresh_identity_match() {
        // Exact match dispatches the armed ordinal (native order, not SID).
        assert_eq!(
            click_action(2, 3, &[20, 3]),
            Ok(InputSemanticAction::WorkspaceSelect { index: 2 })
        );
        // Row moved under the open menu: stale discards, never the wrong
        // Space (a deletion shifts every later ordinal).
        let err = click_action(2, 3, &[20, 41]).expect_err("moved row discards");
        assert!(err.contains("stale"), "{err}");
        // Vanished position discards too.
        let err = click_action(2, 3, &[20]).expect_err("vanished row discards");
        assert!(err.contains("stale"), "{err}");
        // Zero identity never dispatches.
        assert!(click_action(1, 0, &[20]).is_err());
    }

    /// Fake guarded selector backend (the [`crate::workspace_select`]
    /// contract): one native display row, single verified dispatch, no
    /// replay. The click chain ends here exactly like a tap select.
    struct ClickFake {
        row: crate::workspace_select::SelectionSnapshot,
        selects: Vec<u64>,
    }

    impl crate::workspace_select::SelectionBackend for ClickFake {
        fn display_count(&mut self) -> Result<usize, String> {
            Ok(1)
        }
        fn snapshot(&mut self) -> Result<crate::workspace_select::SelectionSnapshot, String> {
            Ok(self.row.clone())
        }
        fn check_output(&mut self, output: &str) -> Result<(), String> {
            if output == "macos-display-1" {
                Ok(())
            } else {
                Err(format!(
                    "product select refuses: reply target output {output} is not the live display macos-display-1; no actuation"
                ))
            }
        }
        fn empty(&mut self, _: u64) -> Result<bool, String> {
            Ok(true)
        }
        fn create(
            &mut self,
            _before: &crate::workspace_select::SelectionSnapshot,
        ) -> Result<(), crate::workspace_select::DispatchError> {
            unreachable!("armed clicks never create");
        }
        fn select(
            &mut self,
            _: &crate::workspace_select::SelectionSnapshot,
            sid: u64,
        ) -> Result<(), crate::workspace_select::DispatchError> {
            self.selects.push(sid);
            self.row.current = sid;
            Ok(())
        }
    }

    fn click_fake() -> ClickFake {
        ClickFake {
            row: crate::workspace_select::SelectionSnapshot {
                detached: None,
                display: "display-a".to_owned(),
                spaces: vec![20, 3],
                current: 20,
            },
            selects: Vec::new(),
        }
    }

    fn open_gates() -> crate::workspace_select::SelectGates {
        crate::workspace_select::SelectGates {
            session_unlocked: true,
            secure_active: false,
            lock_screen: false,
        }
    }

    #[test]
    fn click_chain_reaches_verified_dispatch_or_refuses_before_touch() {
        // Happy path: menu row 2 (SID 3) rides a reply plan (core-resolved
        // target plus live binding) with the rendered SID as a staleness
        // fence only. The guarded drain verifies arrival with exactly one
        // dispatch.
        use crate::runtime_types::ClaimedSelect;
        fn plan(action: crate::runtime_types::InputSemanticAction, op: &str) -> ClaimedSelect {
            let mut claim = ClaimedSelect::tap(action);
            claim.operation_id = Some(op.to_owned());
            claim.select_target_output = Some("macos-display-1".to_owned());
            claim.select_target_workspace = Some("ws-2".to_owned());
            claim.select_native_binding = Some("space-3".to_owned());
            claim.select_baseline = Some(crate::runtime_types::SelectPhysical::Desktop(20));
            claim.expected_sid = Some(3);
            claim.topology_revision = None;
            claim
        }
        let mut fake = click_fake();
        let mut state = crate::workspace_select::SelectionState::default();
        let action = click_action(2, 3, &fake.row.spaces.clone()).expect("fresh click maps");
        let success = crate::workspace_select::drain_claimed_select(
            &mut state,
            &mut fake,
            plan(action, "op-1"),
            &open_gates(),
        )
        .expect("guarded drain dispatches");
        assert_eq!(fake.selects, vec![3], "single dispatch, never replayed");
        assert!(success.effect.changed);
        assert_eq!(fake.row.current, 3, "verified arrival");
        // Stale menu (row moved under the open menu): the mapping refuses
        // before any backend touch — the wrong Space is never selected.
        let fake = click_fake();
        let err = click_action(2, 3, &[20, 41]).expect_err("stale click refuses");
        assert!(err.contains("stale"), "{err}");
        assert!(fake.selects.is_empty());
        // Past-nine rows refuse at the mapping (no armed route), before
        // any backend touch.
        let err = click_action(10, 110, &[20, 3]).expect_err("past-nine refuses");
        assert!(err.contains("1..=9"), "{err}");
        assert!(fake.selects.is_empty());
        // Gated contexts (lock, Secure Input, lock screen) refuse inside
        // the drain with no dispatch and no history advance — the same
        // gates a tap select meets.
        for gates in [
            crate::workspace_select::SelectGates {
                session_unlocked: false,
                ..open_gates()
            },
            crate::workspace_select::SelectGates {
                secure_active: true,
                ..open_gates()
            },
            crate::workspace_select::SelectGates {
                lock_screen: true,
                ..open_gates()
            },
        ] {
            let mut fake = click_fake();
            let mut state = crate::workspace_select::SelectionState::default();
            let action =
                click_action(2, 3, &fake.row.spaces.clone()).expect("mapping precedes gates");
            let failure = crate::workspace_select::drain_claimed_select(
                &mut state,
                &mut fake,
                plan(action, "op-1"),
                &gates,
            )
            .expect_err("gated drain refuses");
            assert!(failure.reason.contains("gated"), "{}", failure.reason);
            assert!(fake.selects.is_empty());
        }
    }

    #[test]
    fn summary_marks_occupied_empty_and_unknown_conservatively() {
        let spaces = vec![11, 12, 13];
        // 11 has a real member; 12 has nothing; 13 has only a zero-area
        // candidate (ambiguous, never empty) plus an unknown-membership
        // window that could sit anywhere (poisons 12 too — honestly).
        let members = vec![
            member(1, 100, "com.example.app", Ok(vec![11])),
            MemberView {
                w: 0.0,
                h: 0.0,
                ..member(2, 101, "com.example.zero", Ok(vec![13]))
            },
            member(3, 102, "com.example.lost", Err(())),
        ];
        let state = summarize_spaces(&spaces, &members, None);
        assert_eq!(
            occupancy(&state),
            vec![
                SpaceOccupancy::Occupied,
                SpaceOccupancy::Unknown,
                SpaceOccupancy::Unknown,
            ]
        );
        // Without the ambiguous windows, 12 and 13 read honestly empty.
        let clean = summarize_spaces(
            &spaces,
            &[member(1, 100, "com.example.app", Ok(vec![11]))],
            None,
        );
        assert_eq!(
            occupancy(&clean),
            vec![
                SpaceOccupancy::Occupied,
                SpaceOccupancy::Empty,
                SpaceOccupancy::Empty,
            ]
        );
    }

    #[test]
    fn summary_counts_hidden_membership_and_shell_never() {
        // Off-current membership (a retained hidden layout) occupies exactly
        // like a current one; shell chrome (Dock bundle, sub-normal layer)
        // on the Space never does.
        let spaces = vec![11, 12];
        let members = vec![
            member(1, 100, "com.example.app", Ok(vec![12])),
            member(9, 50, "com.apple.dock", Ok(vec![11])),
            MemberView {
                layer: -20,
                ..member(8, 51, "com.example.wallpaper", Ok(vec![11]))
            },
        ];
        let state = summarize_spaces(&spaces, &members, Some(100));
        assert_eq!(
            occupancy(&state),
            vec![SpaceOccupancy::Empty, SpaceOccupancy::Occupied]
        );
        // Frontmost PID wins the representative; otherwise lowest (pid, wid).
        assert_eq!(
            state[1].1.as_deref(),
            Some("com.example.app"),
            "frontmost member names the icon"
        );
        let state = summarize_spaces(&spaces, &members, Some(999));
        assert_eq!(
            state[1].1.as_deref(),
            Some("com.example.app"),
            "lowest member names the icon without frontmost"
        );
        assert_eq!(state[0].1, None, "empty Space names nothing");
    }

    #[test]
    fn summary_representative_is_deterministic_without_focus() {
        let spaces = vec![11];
        let members = vec![
            member(7, 300, "com.example.zed", Ok(vec![11])),
            member(5, 200, "com.example.alpha", Ok(vec![11])),
            member(6, 200, "com.example.alpha-second", Ok(vec![11])),
        ];
        let state = summarize_spaces(&spaces, &members, None);
        // Lowest (pid, wid): pid 200 wins, then wid 5.
        assert_eq!(state[0].1.as_deref(), Some("com.example.alpha"));
        // Frontmost pid 300 overrides deterministically (its lowest wid).
        let state = summarize_spaces(&spaces, &members, Some(300));
        assert_eq!(state[0].1.as_deref(), Some("com.example.zed"));
        // Unknown membership never names a representative.
        let state = summarize_spaces(
            &spaces,
            &[member(9, 400, "com.example.lost", Err(()))],
            None,
        );
        assert_eq!(state[0], (SpaceOccupancy::Unknown, None));
        // A sticky multi-Space window homes to each of its Spaces (the
        // shared `candidate_occupied` rule: it is visibly there), so it
        // occupies and names the representative here.
        let state = summarize_spaces(
            &spaces,
            &[member(4, 401, "com.example.sticky", Ok(vec![11, 12]))],
            None,
        );
        assert_eq!(
            state[0],
            (
                SpaceOccupancy::Occupied,
                Some("com.example.sticky".to_owned())
            )
        );
    }

    fn retained(sid: u64, members: &[(u32, u32)]) -> RetainedDomainState {
        RetainedDomainState {
            sid,
            members: members.to_vec(),
        }
    }

    #[test]
    fn retained_summary_needs_completeness_and_names_coverage_gaps_unknown() {
        let spaces = vec![11, 12, 13];
        let domains = vec![retained(11, &[(100, 1)]), retained(12, &[])];
        // No report: every row Unknown, never Empty — not even the
        // memberless domain.
        let state = summarize_retained(&spaces, &domains, false, None);
        assert!(
            state
                .iter()
                .all(|(o, r)| *o == SpaceOccupancy::Unknown && r.is_none()),
            "{state:?}"
        );
        // Complete: occupied, empty, and the unnamed Space (13) Unknown —
        // a coverage gap is never an empty verdict.
        let state = summarize_retained(&spaces, &domains, true, None);
        assert_eq!(
            state,
            vec![
                (SpaceOccupancy::Occupied, Some((100, 1))),
                (SpaceOccupancy::Empty, None),
                (SpaceOccupancy::Unknown, None),
            ]
        );
    }

    #[test]
    fn retained_representative_prefers_frontmost_then_lowest_member() {
        let spaces = vec![11];
        let domains = vec![retained(11, &[(300, 7), (200, 5), (200, 6)])];
        // Lowest (pid, wid) without frontmost evidence.
        assert_eq!(
            summarize_retained(&spaces, &domains, true, None)[0],
            (SpaceOccupancy::Occupied, Some((200, 5)))
        );
        // Frontmost PID wins when it sits on the Space (its lowest wid).
        assert_eq!(
            summarize_retained(&spaces, &domains, true, Some(300))[0],
            (SpaceOccupancy::Occupied, Some((300, 7)))
        );
        // A frontmost PID with no member there never invents one.
        assert_eq!(
            summarize_retained(&spaces, &domains, true, Some(999))[0],
            (SpaceOccupancy::Occupied, Some((200, 5)))
        );
    }

    fn typed_click(position: usize, sid: u64, generation: u64, revision: u64) -> IndicatorClick {
        IndicatorClick {
            kind: IndicatorClickKind::Numbered,
            position,
            expected_sid: sid,
            ui_generation: generation,
            topology_revision: revision,
        }
    }

    fn trailing_binding(
        position: usize,
        sid: u64,
        generation: u64,
        revision: u64,
    ) -> IndicatorClick {
        IndicatorClick {
            kind: IndicatorClickKind::Trailing,
            position,
            expected_sid: sid,
            ui_generation: generation,
            topology_revision: revision,
        }
    }

    #[test]
    fn typed_click_resolves_only_against_its_own_generation_and_revision() {
        // Happy path: render generation 4 at revision 9, fresh row agrees.
        assert_eq!(
            resolve_click(typed_click(2, 3, 4, 9), 4, &[20, 3], 9),
            Ok(InputSemanticAction::WorkspaceSelect { index: 2 })
        );
        // A UI rebuild between render and drain (new current generation)
        // discards the queued click — the segment it names no longer
        // exists as rendered.
        let err = resolve_click(typed_click(2, 3, 4, 9), 5, &[20, 3], 9)
            .expect_err("rebuilt UI discards queued click");
        assert!(err.contains("generation"), "{err}");
        // A topology move between render and drain discards too, even when
        // the row itself looks identical.
        let err = resolve_click(typed_click(2, 3, 4, 9), 4, &[20, 3], 10)
            .expect_err("moved revision discards queued click");
        assert!(err.contains("revision"), "{err}");
        // A row that moved under the click discards instead of selecting
        // the new occupant (a deletion shifts every later ordinal).
        let err = resolve_click(typed_click(2, 3, 4, 9), 4, &[20, 41], 9)
            .expect_err("moved row discards");
        assert!(err.contains("moved"), "{err}");
        // Vanished positions, zero identity, and past-nine segments refuse.
        assert!(resolve_click(typed_click(2, 3, 4, 9), 4, &[20], 9).is_err());
        assert!(resolve_click(typed_click(1, 0, 4, 9), 4, &[20], 9).is_err());
        let err = resolve_click(typed_click(10, 110, 4, 9), 4, &[20, 3], 9)
            .expect_err("past-nine refuses");
        assert!(err.contains("1..=9"), "{err}");
        // A trailing-kind payload never resolves as a numbered select,
        // even when the row agrees.
        assert!(resolve_click(trailing_binding(3, 277, 4, 9), 4, &[1, 277], 9).is_err());
    }

    #[test]
    fn indicator_click_routing_retains_rendered_kind_without_fallback() {
        // Producer-shaped row `[1, 277]`: numbered click on position 2
        // renders with the position-2 SID; trailing slot renders at
        // position 3 with the native last SID.
        let numbered = typed_click(2, 277, 4, 9);
        let trailing = trailing_binding(3, 277, 4, 9);
        // Valid clicks route by kind.
        assert_eq!(
            resolve_indicator_click(numbered, 4, &[1, 277], 9, false),
            Ok(InputSemanticAction::WorkspaceSelect { index: 2 })
        );
        assert_eq!(
            resolve_indicator_click(trailing, 4, &[1, 277], 9, true),
            Ok(InputSemanticAction::WorkspaceSelect { index: 0 })
        );
        // Unarmed production refuses trailing before the engine lane.
        let err = resolve_indicator_click(trailing, 4, &[1, 277], 9, false)
            .expect_err("unarmed trailing refuses");
        assert!(err.contains("unarmed"), "{err}");
        // Stale numbered click when the row shrinks: refuses, never falls
        // back to trailing creation even when armed.
        let err = resolve_indicator_click(numbered, 4, &[1], 9, true)
            .expect_err("shrunk row discards numbered");
        assert!(err.contains("stale"), "{err}");
        // Stale numbered click when the row reorders: refuses, never
        // selects the new occupant and never creates trailing.
        let err = resolve_indicator_click(numbered, 4, &[277, 1], 9, true)
            .expect_err("reordered row discards numbered");
        assert!(err.contains("stale"), "{err}");
        // Stale trailing click on topology change: refuses even when the
        // row contents agree.
        let err = resolve_indicator_click(trailing, 4, &[1, 277], 10, true)
            .expect_err("moved revision discards trailing");
        assert!(err.contains("revision"), "{err}");
        // Stale trailing click when the row appends under it: refuses.
        let err = resolve_indicator_click(trailing, 4, &[1, 277, 21], 9, true)
            .expect_err("appended row discards trailing");
        assert!(err.contains("stale"), "{err}");
        // Discard reasons stay bounded for the log.
        assert!(bound_click_discard_reason(&err).len() <= 163);
    }

    #[test]
    fn diag_pick_copies_only_the_live_enabled_trailing_binding() {
        use super::IndicatorClickKind::{Numbered, Trailing};
        // Rendered row: two numbered segments plus a live trailing slot
        // at position 3 bound to the native last SID under generation 4
        // and revision 9. The pick copies that exact binding.
        let targets = vec![
            (1, 20, 4, 9, Numbered),
            (2, 277, 4, 9, Numbered),
            (3, 277, 4, 9, Trailing),
        ];
        assert_eq!(
            diag_rendered_trailing_click(&targets, &|position| position == 3),
            Some(trailing_binding(3, 277, 4, 9))
        );
        // A disabled slot (unknown occupancy `+?`) refuses: nothing
        // injects past the honest drain refusal.
        assert_eq!(diag_rendered_trailing_click(&targets, &|_| false), None);
        // No trailing slot rendered: nothing to copy (never a direct
        // select-0 substitute).
        let numbered_only = vec![(1, 20, 4, 9, Numbered), (2, 277, 4, 9, Numbered)];
        assert_eq!(
            diag_rendered_trailing_click(&numbered_only, &|_| true),
            None
        );
        assert_eq!(diag_rendered_trailing_click(&[], &|_| true), None);
        // Two trailing bindings (impossible in one render): ambiguous,
        // never guessed.
        let doubled = vec![(3, 277, 4, 9, Trailing), (4, 277, 4, 9, Trailing)];
        assert_eq!(diag_rendered_trailing_click(&doubled, &|_| true), None);
    }

    #[test]
    fn trailing_segment_title_never_reads_empty() {
        let slot = TrailingSlot { position: 3 };
        assert_eq!(trailing_segment_title(slot, SpaceOccupancy::Occupied), "+");
        assert_eq!(trailing_segment_title(slot, SpaceOccupancy::Unknown), "+?");
        assert_eq!(trailing_segment_title(slot, SpaceOccupancy::Empty), "+?");
    }

    #[test]
    fn trailing_slot_offers_only_when_last_not_proven_empty_never_duplicates() {
        // Producer-shaped `[1, 277]`: occupied last offers one trailing
        // slot at position 3; unknown occupancy also offers (the drain
        // refuses unknown instead of appending).
        assert_eq!(
            project_trailing_slot(
                &[1, 277],
                1,
                1,
                IndicatorMode::All,
                SpaceOccupancy::Occupied
            ),
            Some(TrailingSlot { position: 3 })
        );
        assert_eq!(
            project_trailing_slot(
                &[1, 277],
                277,
                1,
                IndicatorMode::All,
                SpaceOccupancy::Unknown
            ),
            Some(TrailingSlot { position: 3 })
        );
        // Proven-empty last reuses the existing slot: no duplicate slot.
        assert_eq!(
            project_trailing_slot(&[1, 277], 1, 1, IndicatorMode::All, SpaceOccupancy::Empty),
            None
        );
        assert_eq!(
            project_trailing_slot(&[1, 277], 277, 1, IndicatorMode::All, SpaceOccupancy::Empty),
            None,
            "current-empty reuses, never duplicates"
        );
        // Off mode, multi-display, unprovable rows, and the shared bound
        // offer nothing.
        assert_eq!(
            project_trailing_slot(
                &[1, 277],
                1,
                1,
                IndicatorMode::Off,
                SpaceOccupancy::Occupied
            ),
            None
        );
        assert_eq!(
            project_trailing_slot(
                &[1, 277],
                1,
                2,
                IndicatorMode::All,
                SpaceOccupancy::Occupied
            ),
            None
        );
        assert_eq!(
            project_trailing_slot(&[], 1, 1, IndicatorMode::All, SpaceOccupancy::Occupied),
            None
        );
        assert_eq!(
            project_trailing_slot(&[1, 0], 1, 1, IndicatorMode::All, SpaceOccupancy::Occupied),
            None
        );
        let full: Vec<u64> = (1..=32).collect();
        assert_eq!(
            project_trailing_slot(&full, 1, 1, IndicatorMode::All, SpaceOccupancy::Occupied),
            None,
            "shared bound holds"
        );
    }

    #[test]
    fn trailing_click_routes_to_index_zero_with_staleness_fences() {
        let click = TrailingClick {
            ui_generation: 4,
            topology_revision: 9,
            render_len: 2,
            render_last_sid: 277,
        };
        // Happy path: fresh row agrees, routes to trailing select-0.
        assert_eq!(
            resolve_trailing_click(click, 4, &[1, 277], 9),
            Ok(InputSemanticAction::WorkspaceSelect { index: 0 })
        );
        // Generation/revision drift discards.
        assert!(
            resolve_trailing_click(click, 5, &[1, 277], 9).is_err(),
            "rebuilt UI discards"
        );
        assert!(
            resolve_trailing_click(click, 4, &[1, 277], 10).is_err(),
            "moved revision discards"
        );
        // Length or last-SID move discards (never the wrong Space).
        assert!(
            resolve_trailing_click(click, 4, &[1], 9).is_err(),
            "shortened row discards"
        );
        assert!(
            resolve_trailing_click(click, 4, &[1, 277, 21], 9).is_err(),
            "appended row discards"
        );
        assert!(
            resolve_trailing_click(click, 4, &[1, 41], 9).is_err(),
            "moved last discards"
        );
        // Zero identity never dispatches.
        let bad = TrailingClick {
            render_last_sid: 0,
            ..click
        };
        assert!(resolve_trailing_click(bad, 4, &[1, 277], 9).is_err());
    }

    fn projected(spaces: &[u64], current: u64) -> IndicatorProjection {
        project_indicator(
            spaces,
            current,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Empty,
            &|_| None,
        )
        .expect("provable row projects")
    }

    #[test]
    fn core_projection_carries_current_workspace_tiling_mode() {
        use tiler_core::world_report::TilingMode;
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-a", 1, true, true, false),
                core_workspace("ws-b", 2, false, false, false),
            ],
        )];
        let mut desires = vec![
            core_desire("ws-a", "out-a", Some("space-20"), false, 0),
            core_desire("ws-b", "out-a", Some("space-10"), false, 1),
        ];
        let project = |desires: &[tiler_core::world_report::WorkspaceDesire]| {
            project_core_indicator(
                &screens,
                desires,
                1,
                IndicatorMode::All,
                &|_| SpaceOccupancy::Empty,
                &|_| None,
                &native_row(&[20, 10], 20),
                &[],
            )
            .expect("provable core rows project")
        };
        // Default retained mode is tiled.
        assert_eq!(project(&desires).tiling, Some(TilingMode::Tiled));
        // Only the CURRENT workspace's mode matters: floating the
        // non-current row leaves the toggle tiled.
        desires[1].tiling_mode = TilingMode::Floating;
        assert_eq!(project(&desires).tiling, Some(TilingMode::Tiled));
        // Floating the current row carries through.
        desires[0].tiling_mode = TilingMode::Floating;
        assert_eq!(project(&desires).tiling, Some(TilingMode::Floating));
    }

    #[test]
    fn unproven_tiling_stays_none_never_guessed() {
        use tiler_core::world_report::TilingMode;
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-a", 1, true, true, false),
                core_workspace("ws-b", 2, false, false, false),
            ],
        )];
        // No desire row for the CURRENT workspace: it has no live native
        // backing to prove, so the projection safe-hides instead of
        // painting an unprovable current.
        let no_current_desire = vec![core_desire("ws-b", "out-a", Some("space-10"), false, 1)];
        let projection = project_core_indicator(
            &screens,
            &no_current_desire,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Empty,
            &|_| None,
            &native_row(&[20, 10], 20),
            &[],
        )
        .expect("unprovable current hides");
        assert!(!projection.visible);
        assert_eq!(projection.tiling, None);
        // A hidden projection carries nothing.
        let desires = vec![
            core_desire("ws-a", "out-a", Some("space-20"), false, 0),
            core_desire("ws-b", "out-a", Some("space-10"), false, 1),
        ];
        let off = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::Off,
            &|_| SpaceOccupancy::Empty,
            &|_| None,
            &native_row(&[20, 10], 20),
            &[],
        )
        .expect("off mode projects hidden");
        assert_eq!(off.tiling, None);
        // The legacy native-order projection never names a core mode.
        assert_eq!(projected(&[20, 3], 20).tiling, None);
        // Sanity: the proven path still reports the mode.
        let proven = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Empty,
            &|_| None,
            &native_row(&[20, 10], 20),
            &[],
        )
        .expect("provable core rows project");
        assert_eq!(proven.tiling, Some(TilingMode::Tiled));
    }

    #[test]
    fn projection_tiling_change_advances_driver_generation() {
        use tiler_core::world_report::TilingMode;
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        let base = projected(&[20, 3], 20);
        assert_eq!(base.tiling, None);
        assert_eq!(
            driver.apply(base.clone(), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(1)
        );
        // The projection equality is the dedup key: a proven mode change
        // applies with a new generation (the checkmark is part of the
        // clickable render).
        let mut tiled = base.clone();
        tiled.tiling = Some(TilingMode::Tiled);
        assert_eq!(
            driver.apply(tiled.clone(), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(2)
        );
        let mut floating = tiled;
        floating.tiling = Some(TilingMode::Floating);
        assert_eq!(
            driver.apply(floating, None, Vec::new(), 9, 0, None),
            DriverApply::Applied(3)
        );
    }

    #[test]
    fn fullscreen_slot_stamp_change_advances_the_click_binding_generation() {
        fn projection(stamp: FullscreenRenderStamp) -> IndicatorProjection {
            IndicatorProjection {
                visible: true,
                hidden_reason: None,
                title: "1".to_owned(),
                rows: vec![IndicatorRow {
                    position: 1,
                    ordinal: 0,
                    sid: 900,
                    current: false,
                    detached_current: false,
                    occupancy: SpaceOccupancy::Occupied,
                    selectable: true,
                    representative: None,
                    core: None,
                    fullscreen: Some(FullscreenSlotTarget {
                        output: "out-a".to_owned(),
                        surface: "fullscreen-900".to_owned(),
                        sid: 900,
                        stamp,
                    }),
                }],
                tiling: None,
                menu_outputs: Vec::new(),
            }
        }
        let first = unhomed_stamp();
        let mut later = first.clone();
        later.revision += 1;
        later.observation_seq += 1;
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        assert_eq!(
            driver.apply(projection(first), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(1)
        );
        // Identical output/surface/SID but a newer accepted stamp: the
        // render binding itself moved, so the clickable generation advances
        // and a click queued against the old render refuses by generation.
        assert_eq!(
            driver.apply(projection(later.clone()), None, Vec::new(), 9, 1, None),
            DriverApply::Applied(2)
        );
        assert_eq!(
            driver.last().expect("render cached").rows[0]
                .fullscreen
                .as_ref()
                .expect("slot binding")
                .stamp,
            later,
            "the refreshed render binds the newer accepted snapshot"
        );
    }

    #[test]
    fn driver_needs_tick_tracks_indicator_revision() {
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        assert!(
            driver.needs_tick_with_revision(9, 0, None, 4),
            "empty cache always rebuilds"
        );
        assert_eq!(
            driver.apply_with_revision(projected(&[20, 3], 20), None, Vec::new(), 9, 0, None, 4),
            DriverApply::Applied(1)
        );
        assert!(
            !driver.needs_tick_with_revision(9, 0, None, 4),
            "a steady applied revision does not retrigger"
        );
        assert!(
            driver.needs_tick_with_revision(9, 0, None, 5),
            "a moved indicator revision repaints on the reply alone"
        );
        // The legacy wrapper pins revision 0 and stays stable after its
        // own apply.
        let mut legacy = IndicatorDriver::new(IndicatorMode::All);
        assert_eq!(
            legacy.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(1)
        );
        assert!(!legacy.needs_tick(9, 0, None));
        // Teardown forgets the revision too; the empty-cache clause
        // already forces the rebuild.
        driver.teardown();
        assert!(driver.needs_tick_with_revision(9, 0, None, 4));
    }

    #[test]
    fn driver_counts_only_accepted_toggles() {
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        assert_eq!(driver.toggles(), 0);
        driver.toggle_submitted();
        assert_eq!(driver.toggles(), 1);
    }

    #[test]
    fn toggle_click_forwards_neutral_intent_or_discards_stale() {
        assert_eq!(
            toggle_click_action(7, 7),
            Ok(InputSemanticAction::IndicatorToggleWorkspaceTiling)
        );
        let reason = toggle_click_action(7, 8).expect_err("generation drift discards");
        assert!(reason.contains("stale tiling toggle discarded"));
        assert!(reason.contains("g7"));
        assert!(reason.contains("current 8"));
        // Sentinel tag: workspace rows are 1-based, so 0 is never a row.
        assert_eq!(TOGGLE_TILING_MENU_TAG, 0);
        assert!(!is_workspace_row_tag(TOGGLE_TILING_MENU_TAG));
        assert!(is_workspace_row_tag(1));
        assert!(is_workspace_row_tag(9));
    }

    fn menu_row(
        position: usize,
        ordinal: usize,
        current: bool,
        selectable: bool,
        occupancy: SpaceOccupancy,
        output: Option<&str>,
        fullscreen_output: Option<&str>,
    ) -> IndicatorRow {
        IndicatorRow {
            position,
            ordinal,
            sid: 100 + position as u64,
            current,
            detached_current: false,
            occupancy,
            selectable,
            representative: None,
            core: output.map(|output| CoreRowTarget {
                output: output.to_owned(),
                workspace: format!("ws-{position}"),
                native_binding: Some(format!("space-{}", 100 + position)),
                spare: false,
            }),
            fullscreen: fullscreen_output.map(|output| FullscreenSlotTarget {
                output: output.to_owned(),
                surface: format!("fs-{position}"),
                sid: 900 + position as u64,
                stamp: FullscreenRenderStamp::default(),
            }),
        }
    }

    fn menu_expected(
        rows: &[IndicatorMenuRow<'_>],
    ) -> Vec<(String, bool, bool, IndicatorMenuBinding)> {
        rows.iter()
            .map(|row| {
                (
                    row.label.as_ref().to_owned(),
                    row.enabled,
                    row.checked,
                    row.binding,
                )
            })
            .collect()
    }

    const INERT: IndicatorMenuBinding = IndicatorMenuBinding::Inert;
    const DEFAULT_NOTICE: IndicatorMenuBinding =
        IndicatorMenuBinding::Default { notice_after: true };

    #[test]
    fn menu_rows_production_unknown_state_disables_current_and_defaults() {
        use tiler_core::app_menu::{
            CURRENT_LABEL, DEFAULT_LABEL, QUIT_LABEL, SETTINGS_LABEL, STATUS_UNAVAILABLE_LABEL,
        };
        let rows = vec![
            menu_row(
                1,
                1,
                true,
                true,
                SpaceOccupancy::Occupied,
                Some("out-a"),
                None,
            ),
            menu_row(
                2,
                2,
                false,
                true,
                SpaceOccupancy::Empty,
                Some("out-a"),
                None,
            ),
        ];
        // Production always leaves the default unknown and Settings
        // unavailable, whatever the proven current mode is.
        for tiling in [None, Some(tiler_core::world_report::TilingMode::Tiled)] {
            let state = IndicatorMenuState::production(tiling);
            assert_eq!(state.default_tiled, None);
            assert!(!state.settings_available);
        }
        let state = IndicatorMenuState::production(None);
        let input = app_menu_input(&rows, None, &state, &[]);
        let menu = indicator_menu_rows(&input, &rows, None, 7);
        assert_eq!(
            menu_expected(&menu),
            vec![
                (STATUS_UNAVAILABLE_LABEL.to_owned(), false, false, INERT),
                (
                    CURRENT_LABEL.to_owned(),
                    false,
                    false,
                    IndicatorMenuBinding::Current { ui_generation: 7 }
                ),
                (DEFAULT_LABEL.to_owned(), false, false, DEFAULT_NOTICE),
                // One shown group carries no heading; its first
                // workspace row carries the group separator (asserted
                // below with the single-group flags).
                (
                    "Workspace 1".to_owned(),
                    true,
                    true,
                    IndicatorMenuBinding::Workspace { position: 1 }
                ),
                (
                    "Workspace 2".to_owned(),
                    true,
                    false,
                    IndicatorMenuBinding::Workspace { position: 2 }
                ),
                (SETTINGS_LABEL.to_owned(), false, false, INERT),
                (
                    QUIT_LABEL.to_owned(),
                    true,
                    false,
                    IndicatorMenuBinding::Quit
                ),
            ],
            "no conflict row, unavailable status, disabled state rows, one group; \
             Quit is the only routed fixed row besides workspace/current bindings"
        );
        // Unknown default: the submenu parent is childless.
        let default_row = menu
            .iter()
            .find(|row| row.binding == DEFAULT_NOTICE)
            .expect("default parent row");
        assert!(default_row.children.is_empty());
        // Separator flags (single group): current row, first
        // workspace of the shown group, and Settings only.
        assert_eq!(
            menu.iter()
                .map(|row| row.separator_before)
                .collect::<Vec<_>>(),
            vec![false, true, false, true, false, true, false]
        );
        assert_eq!(input.outputs.len(), 1);
        assert_eq!(input.outputs[0].key, "out-a");
        assert_eq!(input.outputs[0].origin, None);
        assert!(!input.outputs[0].primary);
        // No production conflict or status source is invented.
        assert_eq!(input.conflict_label, None);
        assert_eq!(input.status_label, None);
        assert!(input.quit_supported);
    }

    #[test]
    fn menu_rows_known_current_and_both_default_states_through_mapping() {
        let rows = vec![menu_row(
            1,
            1,
            true,
            true,
            SpaceOccupancy::Occupied,
            Some("out-a"),
            None,
        )];
        // Known tiled current + tiled default: the submenu parent shows
        // the value, its Tiled child is checked, and the current row
        // stays generation-bound to the toggle route.
        let tiled_input = app_menu_input(
            &rows,
            None,
            &IndicatorMenuState {
                current_tiled: Some(true),
                default_tiled: Some(true),
                settings_available: false,
            },
            &[],
        );
        let tiled_menu = indicator_menu_rows(&tiled_input, &rows, None, 7);
        let tiled = menu_expected(&tiled_menu);
        assert!(tiled.contains(&(
            "Tile current workspace".to_owned(),
            true,
            true,
            IndicatorMenuBinding::Current { ui_generation: 7 }
        )));
        assert!(tiled.contains(&(
            "New workspaces: Tiled".to_owned(),
            true,
            false,
            DEFAULT_NOTICE
        )));
        let tiled_default = tiled_menu
            .iter()
            .find(|row| row.binding == DEFAULT_NOTICE)
            .expect("default parent row");
        assert_eq!(
            tiled_default.children,
            vec![
                IndicatorMenuChild {
                    label: "Tiled",
                    checked: true
                },
                IndicatorMenuChild {
                    label: "Floating",
                    checked: false
                },
            ]
        );
        // Known floating current + floating default: checks follow.
        let floating_input = app_menu_input(
            &rows,
            None,
            &IndicatorMenuState {
                current_tiled: Some(false),
                default_tiled: Some(false),
                settings_available: false,
            },
            &[],
        );
        let floating_menu = indicator_menu_rows(&floating_input, &rows, None, 7);
        let floating = menu_expected(&floating_menu);
        assert!(floating.contains(&(
            "Tile current workspace".to_owned(),
            true,
            false,
            IndicatorMenuBinding::Current { ui_generation: 7 }
        )));
        assert!(floating.contains(&(
            "New workspaces: Floating".to_owned(),
            true,
            false,
            DEFAULT_NOTICE
        )));
        let floating_default = floating_menu
            .iter()
            .find(|row| row.binding == DEFAULT_NOTICE)
            .expect("default parent row");
        assert_eq!(
            floating_default.children,
            vec![
                IndicatorMenuChild {
                    label: "Tiled",
                    checked: false
                },
                IndicatorMenuChild {
                    label: "Floating",
                    checked: true
                },
            ]
        );
        // Production state maps the proven mode and nothing else.
        assert_eq!(
            IndicatorMenuState::production(Some(tiler_core::world_report::TilingMode::Tiled))
                .current_tiled,
            Some(true)
        );
        assert_eq!(
            IndicatorMenuState::production(Some(tiler_core::world_report::TilingMode::Floating))
                .current_tiled,
            Some(false)
        );
        assert_eq!(IndicatorMenuState::production(None).current_tiled, None);
    }

    #[test]
    fn menu_rows_group_outputs_current_unselectable_fullscreen_and_trailing() {
        use IndicatorMenuBinding::Workspace;
        let rows = vec![
            menu_row(
                1,
                1,
                true,
                true,
                SpaceOccupancy::Occupied,
                Some("out-a"),
                None,
            ),
            // Unknown occupancy is known-unknown; unselectable stays disabled.
            menu_row(
                2,
                2,
                false,
                false,
                SpaceOccupancy::Unknown,
                Some("out-a"),
                None,
            ),
            // A fullscreen slot carries the contextual label, never an ordinal.
            menu_row(
                3,
                0,
                false,
                true,
                SpaceOccupancy::Unknown,
                None,
                Some("out-a"),
            ),
            menu_row(4, 1, true, true, SpaceOccupancy::Empty, Some("out-b"), None),
            menu_row(
                5,
                2,
                false,
                true,
                SpaceOccupancy::Occupied,
                Some("out-b"),
                None,
            ),
        ];
        let state = IndicatorMenuState::production(None);
        let trailing = Some((TrailingSlot { position: 6 }, SpaceOccupancy::Occupied));
        let input = app_menu_input(&rows, trailing, &state, &[]);
        let menu = indicator_menu_rows(&input, &rows, trailing, 7);
        assert_eq!(
            menu_expected(&menu),
            vec![
                ("Status unavailable".to_owned(), false, false, INERT),
                (
                    "Tile current workspace".to_owned(),
                    false,
                    false,
                    IndicatorMenuBinding::Current { ui_generation: 7 }
                ),
                ("New workspaces".to_owned(), false, false, DEFAULT_NOTICE),
                // Two shown groups carry neutral Display headings in
                // core order (unknown origins sort by key: out-a, out-b).
                ("Display 1".to_owned(), false, false, INERT),
                (
                    "Workspace 1".to_owned(),
                    true,
                    true,
                    Workspace { position: 1 }
                ),
                // Unselectable keeps its workspace binding but stays
                // disabled: no selectable action, and the drain refuses.
                (
                    "Workspace 2 (occupancy unknown)".to_owned(),
                    false,
                    false,
                    Workspace { position: 2 }
                ),
                (
                    "Fullscreen".to_owned(),
                    true,
                    false,
                    Workspace { position: 3 }
                ),
                ("Display 2".to_owned(), false, false, INERT),
                (
                    "Workspace 1".to_owned(),
                    true,
                    true,
                    Workspace { position: 4 }
                ),
                (
                    "Workspace 2".to_owned(),
                    true,
                    false,
                    Workspace { position: 5 }
                ),
                // The trailing slot joins the last group, enabled only when proven.
                (
                    "New workspace".to_owned(),
                    true,
                    false,
                    Workspace { position: 6 }
                ),
                ("Settings...".to_owned(), false, false, INERT),
                ("Quit".to_owned(), true, false, IndicatorMenuBinding::Quit),
            ],
            "typed bindings route workspace/current/quit; every other row is inert"
        );
        // Separator flags (two groups): current row, each heading,
        // and Settings only (workspace rows after a heading carry no
        // separator).
        assert_eq!(
            menu.iter()
                .map(|row| row.separator_before)
                .collect::<Vec<_>>(),
            vec![
                false, true, false, true, false, false, false, true, false, false, false, true,
                false
            ]
        );
        // An unknown-occupancy trailing slot renders disabled, never falsely armed.
        let trailing = Some((TrailingSlot { position: 6 }, SpaceOccupancy::Unknown));
        let input = app_menu_input(&rows, trailing, &state, &[]);
        let menu = indicator_menu_rows(&input, &rows, trailing, 7);
        let trailing_row = menu
            .iter()
            .find(|row| row.label.as_ref() == "New workspace (occupancy unknown)")
            .expect("unknown trailing row");
        assert_eq!(
            (
                trailing_row.enabled,
                trailing_row.checked,
                trailing_row.binding
            ),
            (false, false, Workspace { position: 6 })
        );
    }

    #[test]
    fn menu_rows_sorted_groups_keep_captured_segment_picks() {
        use IndicatorMenuBinding::Workspace;
        // Producer order is out-b (positions 1-2) then out-a
        // (positions 3-4); unknown origins sort by key, so the menu
        // shows out-a first. Each workspace row must keep its own
        // captured position via workspace_index, never the position
        // at its display slot.
        let rows = vec![
            menu_row(
                1,
                1,
                true,
                true,
                SpaceOccupancy::Occupied,
                Some("out-b"),
                None,
            ),
            menu_row(
                2,
                2,
                false,
                true,
                SpaceOccupancy::Empty,
                Some("out-b"),
                None,
            ),
            menu_row(3, 1, true, true, SpaceOccupancy::Empty, Some("out-a"), None),
            menu_row(
                4,
                2,
                false,
                true,
                SpaceOccupancy::Occupied,
                Some("out-a"),
                None,
            ),
        ];
        let state = IndicatorMenuState::production(None);
        let input = app_menu_input(&rows, None, &state, &[]);
        let menu = indicator_menu_rows(&input, &rows, None, 7);
        let workspace_rows: Vec<_> = menu
            .iter()
            .filter(|row| matches!(row.binding, Workspace { .. }))
            .collect();
        assert_eq!(
            workspace_rows
                .iter()
                .map(|row| (row.label.as_ref(), row.binding))
                .collect::<Vec<_>>(),
            vec![
                ("Workspace 1", Workspace { position: 3 }),
                ("Workspace 2", Workspace { position: 4 }),
                ("Workspace 1", Workspace { position: 1 }),
                ("Workspace 2", Workspace { position: 2 }),
            ],
            "sorted display order keeps producer segment picks (exact bindings)"
        );
    }

    #[test]
    fn menu_rows_spare_suffix_and_unknown_precedence() {
        // The explicit core spare designation mints "(spare)" only
        // when occupancy is known; known-unknown wins over spare.
        let label_for = |occupancy: SpaceOccupancy, spare: bool| {
            let mut row = menu_row(1, 3, false, true, occupancy, Some("out-a"), None);
            row.core.as_mut().expect("core row").spare = spare;
            let rows = vec![row];
            let state = IndicatorMenuState::production(None);
            let input = app_menu_input(&rows, None, &state, &[]);
            // Structured facts only: no label is inferred from glyphs.
            assert_eq!(input.outputs[0].workspaces[0].spare, spare);
            assert_eq!(
                input.outputs[0].workspaces[0].occupancy_unknown,
                occupancy == SpaceOccupancy::Unknown
            );
            let menu = indicator_menu_rows(&input, &rows, None, 7);
            menu.iter()
                .find(|row| matches!(row.binding, IndicatorMenuBinding::Workspace { .. }))
                .expect("workspace row")
                .label
                .as_ref()
                .to_owned()
        };
        assert_eq!(
            label_for(SpaceOccupancy::Empty, true),
            "Workspace 3 (spare)"
        );
        assert_eq!(label_for(SpaceOccupancy::Occupied, false), "Workspace 3");
        assert_eq!(
            label_for(SpaceOccupancy::Unknown, true),
            "Workspace 3 (occupancy unknown)"
        );
    }

    #[test]
    fn menu_output_geometry_flips_appkit_y_exactly() {
        fn display(x: f64, y: f64, h: f64) -> crate::ffi::NsDisplay {
            let frame = crate::ffi::DisplayRect { x, y, w: 1440.0, h };
            crate::ffi::NsDisplay {
                cg_id: 1,
                uuid: Some("uuid".to_owned()),
                frame,
                visible: frame,
                scale: 1.0,
            }
        }
        let output = |x: f64, y: f64, h: f64, primary_h: f64| {
            menu_output_for_display("out", &display(x, y, h), primary_h)
        };
        // Primary at the AppKit origin: top = primary_h - (0 + h).
        assert_eq!(
            output(0.0, 0.0, 900.0, 900.0),
            IndicatorMenuOutput {
                key: "out".to_owned(),
                origin: Some((0, 0)),
                primary: true,
            }
        );
        assert_eq!(output(-0.0, -0.0, 900.0, 900.0).origin, Some((0, 0)));
        assert!(output(-0.0, -0.0, 900.0, 900.0).primary);
        // A common 0.0 datum shifts every top equally (ordering only);
        // primary inference is independent of the datum.
        assert_eq!(output(0.0, 0.0, 900.0, 0.0).origin, Some((0, -900)));
        assert!(output(0.0, 0.0, 900.0, 0.0).primary);
        // Tops, not bottoms: a shorter display at y=300,h=600 has the
        // same top as the primary (900 - 900 = 0), where a bottom
        // flip would give -300. Above/below same-height displays
        // flip sign as before.
        assert_eq!(output(0.0, 300.0, 600.0, 900.0).origin, Some((0, 0)));
        assert!(!output(0.0, 300.0, 600.0, 900.0).primary);
        assert_eq!(
            output(1440.0, 900.0, 900.0, 900.0).origin,
            Some((1440, -900))
        );
        assert_eq!(
            output(-1440.0, -900.0, 900.0, 900.0).origin,
            Some((-1440, 900))
        );
        // Only exactly representable coordinates become origins.
        assert_eq!(output(1.5, 0.0, 900.0, 900.0).origin, None);
        assert_eq!(output(0.0, 0.0, 900.5, 900.0).origin, None);
        assert_eq!(output(0.0, f64::NAN, 900.0, 900.0).origin, None);
        assert_eq!(output(0.0, 0.0, 900.0, f64::NAN).origin, None);
        assert_eq!(output(3.0e9, 0.0, 900.0, 900.0).origin, None);
        assert_eq!(
            output(f64::from(i32::MAX), 0.0, 900.0, 900.0).origin,
            Some((i32::MAX, 0))
        );
        assert_eq!(output(2_147_483_648.0, 0.0, 900.0, 900.0).origin, None);
        assert_eq!(output(0.0, -3.0e9, 0.0, 0.0).origin, None);
        assert_eq!(
            output(-2_147_483_648.0, 0.0, 900.0, 900.0).origin,
            Some((i32::MIN, 0))
        );
    }

    #[test]
    fn driver_geometry_only_change_advances_generation() {
        // Menu geometry rides the projection equality the driver dedups
        // on: a display move with identical rows must rebuild (new
        // generation), never dedup into the stale menu order.
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        let base = projected(&[20, 3], 20);
        assert_eq!(
            driver.apply(base.clone(), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(1)
        );
        let mut moved = base;
        moved.menu_outputs = vec![IndicatorMenuOutput {
            key: "out".to_owned(),
            origin: Some((1440, -900)),
            primary: false,
        }];
        assert_eq!(
            driver.apply(moved, None, Vec::new(), 9, 0, None),
            DriverApply::Applied(2)
        );
    }

    #[test]
    fn menu_rows_settings_available_vs_unavailable() {
        use tiler_core::app_menu::SETTINGS_LABEL;
        let rows = vec![menu_row(
            1,
            1,
            true,
            true,
            SpaceOccupancy::Occupied,
            Some("out-a"),
            None,
        )];
        // Settings renders by label (its binding stays inert either way:
        // availability is a portable state input, not a native route).
        let settings_row = |settings_available: bool| {
            let state = IndicatorMenuState {
                current_tiled: None,
                default_tiled: None,
                settings_available,
            };
            let input = app_menu_input(&rows, None, &state, &[]);
            let menu = indicator_menu_rows(&input, &rows, None, 7);
            assert_eq!(input.settings_available, settings_available);
            let row = menu
                .iter()
                .find(|row| row.label.as_ref() == SETTINGS_LABEL)
                .expect("settings row always renders");
            (row.enabled, row.checked, row.binding)
        };
        assert_eq!(settings_row(true), (true, false, INERT));
        assert_eq!(settings_row(false), (false, false, INERT));
        // Production never reports a launcher it does not wire.
        assert!(!settings_row(IndicatorMenuState::production(None).settings_available).0);
    }

    #[test]
    fn menu_quit_latch_is_sticky_and_idempotent() {
        // One shared latch serves the native target (requests) and the
        // loop (reads): the first request sticks, repeats are no-ops.
        // Loop priority itself is structural (checks beside the watchdog
        // and before the drains), not something this latch can prove.
        let latch = std::sync::Arc::new(IndicatorQuitLatch::default());
        assert!(!latch.requested());
        let target_side = std::sync::Arc::clone(&latch);
        target_side.request();
        assert!(
            latch.requested(),
            "a pick through the shared handle latches"
        );
        latch.request();
        assert!(
            latch.requested(),
            "repeated picks keep the latch; it never clears"
        );
    }

    #[test]
    fn driver_dedups_change_only_and_counts_visible_applies() {
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        assert!(driver.armed());
        assert!(driver.needs_tick(9, 0, None), "empty cache always rebuilds");
        // First render applies as generation 1.
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(1)
        );
        assert_eq!(driver.updates(), 1);
        // Identical projection at new observation counts: trigger fires
        // (observations moved) but the apply dedups — no native push.
        assert!(
            driver.needs_tick(9, 1, None),
            "observation publish retriggers"
        );
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 1, None),
            DriverApply::Duplicate
        );
        assert_eq!(driver.updates(), 1, "duplicate never pushes");
        assert_eq!(
            driver.generation(),
            1,
            "duplicate never advances generation"
        );
        // A changed render (native switch) applies with a new generation.
        assert!(driver.needs_tick(10, 1, None), "revision move retriggers");
        assert_eq!(
            driver.apply(projected(&[20, 3], 3), None, Vec::new(), 10, 1, None),
            DriverApply::Applied(2)
        );
        assert_eq!(driver.updates(), 2);
        // Steady state stays silent: no trigger, no apply.
        assert!(!driver.needs_tick(10, 1, None));
    }

    #[test]
    fn startup_capture_gates_transient_unknown_until_coherent_complete() {
        use crate::runtime::{
            IndicatorCaptureProvenance, WorkspaceOccupancyDomain, WorkspaceOccupancyReport,
        };
        fn stamp(seq: u64, revision: u64, complete: bool) -> IndicatorCaptureProvenance {
            IndicatorCaptureProvenance {
                capture_seq: seq,
                topology_revision: Some(revision),
                observation_seq: seq,
                core_generation: format!("gen-{seq}"),
                inventory_complete: complete,
            }
        }
        fn report_for(
            provenance: &IndicatorCaptureProvenance,
            domains: Vec<WorkspaceOccupancyDomain>,
        ) -> WorkspaceOccupancyReport {
            WorkspaceOccupancyReport {
                context_present: true,
                context_revision: provenance.topology_revision.unwrap_or(0),
                domains,
                provenance: Some(provenance.clone()),
            }
        }
        fn occupied_domain(workspace: &str) -> WorkspaceOccupancyDomain {
            WorkspaceOccupancyDomain {
                workspace: workspace.to_owned(),
                current: true,
                members: vec![(100, 1)],
            }
        }
        // The real production driver state, not a parallel model.
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        let visible = projected(&[20, 3], 20);

        // Startup, coherent but INCOMPLETE inventory: the occupancy render
        // would read Unknown transiently. It must not paint before the
        // first coherent accepted complete capture.
        let incomplete = stamp(1, 9, false);
        let incomplete_report = report_for(&incomplete, vec![occupied_domain("space-20")]);
        let verdict = decide_indicator_capture(
            driver.settled(),
            Some(&incomplete_report),
            Some(&incomplete),
            9,
            IndicatorTopologyEvidence::Reportable,
            false,
        );
        assert_eq!(
            verdict,
            IndicatorCaptureVerdict::Defer,
            "pre-settlement incomplete capture must defer, never paint transient unknown"
        );
        if verdict == IndicatorCaptureVerdict::Paint {
            let _ = driver.apply(visible.clone(), None, Vec::new(), 9, 0, None);
        }
        assert!(
            driver.last().is_none(),
            "transient startup unknown must never reach a paint"
        );

        // Settled: a coherent complete capture paints, then a later mixed
        // occupancy/pager pair keeps the existing render instead of
        // replacing it (the AppKit handle survives; inputs are disarmed by
        // the caller).
        let settled_stamp = stamp(2, 9, true);
        let settled_report = report_for(&settled_stamp, vec![occupied_domain("space-20")]);
        // A complete capture that did not observe the live topology is
        // still torn: startup must not end on it.
        assert_eq!(
            decide_indicator_capture(
                driver.settled(),
                Some(&settled_report),
                Some(&settled_stamp),
                10,
                IndicatorTopologyEvidence::Reportable,
                false,
            ),
            IndicatorCaptureVerdict::Defer,
            "a pre-settlement capture from another topology revision must defer"
        );
        assert_eq!(
            decide_indicator_capture(
                driver.settled(),
                Some(&settled_report),
                Some(&settled_stamp),
                9,
                IndicatorTopologyEvidence::Reportable,
                false,
            ),
            IndicatorCaptureVerdict::Paint,
            "the first coherent accepted complete capture may paint"
        );
        assert_eq!(
            driver.apply(visible.clone(), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(1)
        );
        driver.mark_settled();
        let previous = driver.last().cloned();
        let newer_pager = stamp(3, 9, true);
        assert_eq!(
            decide_indicator_capture(
                driver.settled(),
                Some(&settled_report),
                Some(&newer_pager),
                9,
                IndicatorTopologyEvidence::Reportable,
                false,
            ),
            IndicatorCaptureVerdict::Hold,
            "occupancy and pager from different accepted captures must hold the live item"
        );
        assert_eq!(
            driver.last(),
            previous.as_ref(),
            "a held mixed revision must preserve the existing render"
        );
        // A topology revision the capture did not observe is the same torn
        // state, not a paint.
        assert_eq!(
            decide_indicator_capture(
                driver.settled(),
                Some(&settled_report),
                Some(&settled_stamp),
                10,
                IndicatorTopologyEvidence::Reportable,
                false,
            ),
            IndicatorCaptureVerdict::Hold,
            "a capture from another topology revision must hold, never paint"
        );
        // The matching accepted capture resumes painting.
        assert_eq!(
            decide_indicator_capture(
                driver.settled(),
                Some(&settled_report),
                Some(&settled_stamp),
                9,
                IndicatorTopologyEvidence::Reportable,
                false,
            ),
            IndicatorCaptureVerdict::Paint,
            "the matching accepted capture resumes painting"
        );
        // Steady-state truthful Unknown stays allowed: after settlement a
        // coherent incomplete capture paints, and a COMPLETE capture whose
        // inventory legitimately lacks a domain is intrinsic Unknown, not
        // a reason to withhold.
        let later_incomplete = stamp(4, 9, false);
        assert_eq!(
            decide_indicator_capture(
                driver.settled(),
                Some(&report_for(
                    &later_incomplete,
                    vec![occupied_domain("space-20")]
                )),
                Some(&later_incomplete),
                9,
                IndicatorTopologyEvidence::Reportable,
                false,
            ),
            IndicatorCaptureVerdict::Paint,
            "after settlement a coherent incomplete capture paints truthful unknown"
        );
        let sparse = stamp(5, 9, true);
        assert_eq!(
            decide_indicator_capture(
                driver.settled(),
                Some(&report_for(&sparse, Vec::new())),
                Some(&sparse),
                9,
                IndicatorTopologyEvidence::Reportable,
                false,
            ),
            IndicatorCaptureVerdict::Paint,
            "a complete capture may lack a domain; intrinsic unknown still paints"
        );
        // A later safety teardown (lock, unreadable topology, shutdown)
        // removes the item but never restarts startup gating: the next
        // coherent incomplete capture still paints truthful unknown.
        driver.teardown();
        assert!(
            driver.settled(),
            "teardown must not restart startup suppression"
        );
    }

    fn capture_stamp(
        seq: u64,
        revision: u64,
        complete: bool,
    ) -> crate::runtime::IndicatorCaptureProvenance {
        crate::runtime::IndicatorCaptureProvenance {
            capture_seq: seq,
            topology_revision: Some(revision),
            observation_seq: seq,
            core_generation: format!("gen-{seq}"),
            inventory_complete: complete,
        }
    }

    fn capture_report(
        provenance: &crate::runtime::IndicatorCaptureProvenance,
        domains: Vec<crate::runtime::WorkspaceOccupancyDomain>,
    ) -> crate::runtime::WorkspaceOccupancyReport {
        crate::runtime::WorkspaceOccupancyReport {
            context_present: true,
            context_revision: provenance.topology_revision.unwrap_or(0),
            domains,
            provenance: Some(provenance.clone()),
        }
    }

    fn capture_occupied_domain(workspace: &str) -> crate::runtime::WorkspaceOccupancyDomain {
        crate::runtime::WorkspaceOccupancyDomain {
            workspace: workspace.to_owned(),
            current: true,
            members: vec![(100, 1)],
        }
    }

    #[test]
    fn controller_rearms_after_topology_revert_while_disarmed() {
        let mut controller = IndicatorController::with_startup_deadline(
            IndicatorMode::All,
            STARTUP_SETTLEMENT_DEADLINE,
        );
        let visible = projected(&[20, 3], 20);
        assert_eq!(
            controller.apply_with_revision(visible.clone(), None, Vec::new(), 9, 0, None, 0),
            DriverApply::Applied(1)
        );
        controller.driver_mut().mark_settled();
        assert!(
            !controller.needs_tick(9, 0, None, 0),
            "a steady applied render is quiet"
        );

        // R2 is live but no accepted capture has observed it: Hold/disarm.
        let r1 = capture_stamp(1, 9, true);
        let r1_report = capture_report(&r1, vec![capture_occupied_domain("space-20")]);
        assert_eq!(
            controller.capture_verdict(
                Some(&r1_report),
                Some(&r1),
                10,
                IndicatorTopologyEvidence::Reportable,
            ),
            IndicatorCaptureVerdict::Hold
        );
        controller.disarm();
        // Topology reverts to R1 before any new reply. The driver's content
        // trigger is quiet (cached render == R1), but a disarmed item must
        // still schedule the tick that consumes the matching capture.
        assert!(
            controller.needs_tick(9, 0, None, 0),
            "disarmed item always schedules its re-arm tick"
        );
        assert_eq!(
            controller.capture_verdict(
                Some(&r1_report),
                Some(&r1),
                9,
                IndicatorTopologyEvidence::Reportable,
            ),
            IndicatorCaptureVerdict::Paint,
            "the reverted R1 topology admits the matching capture"
        );
        // The matching capture leaves the render identical, so the driver
        // dedups; the guard pushes the surviving handle explicitly and the
        // controller clears the latch.
        assert_eq!(
            controller.apply_with_revision(visible, None, Vec::new(), 9, 0, None, 0),
            DriverApply::Duplicate
        );
        assert!(controller.should_rearm_duplicate());
        controller.rearm();
        assert!(!controller.should_rearm_duplicate());
        assert!(
            !controller.needs_tick(9, 0, None, 0),
            "re-armed and steady once more"
        );
    }

    #[test]
    fn controller_bounded_startup_deadline_paints_incomplete_capture() {
        let incomplete = capture_stamp(1, 9, false);
        let incomplete_report =
            capture_report(&incomplete, vec![capture_occupied_domain("space-20")]);

        // Before the deadline an incomplete startup capture still defers.
        let gated = IndicatorController::with_startup_deadline(
            IndicatorMode::All,
            std::time::Duration::from_secs(3600),
        );
        assert_eq!(
            gated.capture_verdict(
                Some(&incomplete_report),
                Some(&incomplete),
                9,
                IndicatorTopologyEvidence::Reportable,
            ),
            IndicatorCaptureVerdict::Defer,
            "startup must not flash a transient unknown render"
        );
        // A coherent COMPLETE capture may paint before the deadline.
        let complete = capture_stamp(2, 9, true);
        let complete_report = capture_report(&complete, vec![capture_occupied_domain("space-20")]);
        assert_eq!(
            gated.capture_verdict(
                Some(&complete_report),
                Some(&complete),
                9,
                IndicatorTopologyEvidence::Reportable,
            ),
            IndicatorCaptureVerdict::Paint
        );
        // Past the deadline the same coherent incomplete capture paints
        // truthful steady-state Unknown rows instead of wedging startup.
        let expired = IndicatorController::with_startup_deadline(
            IndicatorMode::All,
            std::time::Duration::ZERO,
        );
        assert!(expired.startup_expired());
        assert_eq!(
            expired.capture_verdict(
                Some(&incomplete_report),
                Some(&incomplete),
                9,
                IndicatorTopologyEvidence::Reportable,
            ),
            IndicatorCaptureVerdict::Paint,
            "a hung app or skipped display cannot wedge startup forever"
        );
        // The deadline never supplies a capture identity: an absent report
        // or a report/pager pair from different captures still cannot paint.
        assert_eq!(
            expired.capture_verdict(None, None, 9, IndicatorTopologyEvidence::Unknown),
            IndicatorCaptureVerdict::Defer,
            "no capture identity never paints, even past the deadline"
        );
        let other = capture_stamp(3, 9, true);
        let torn_report = capture_report(&other, vec![capture_occupied_domain("space-20")]);
        assert_eq!(
            expired.capture_verdict(
                Some(&torn_report),
                Some(&incomplete),
                9,
                IndicatorTopologyEvidence::Reportable,
            ),
            IndicatorCaptureVerdict::Defer,
            "a torn report/pager pair never paints, even past the deadline"
        );
    }

    #[test]
    fn controller_hides_stable_unreportable_topology_but_holds_join_lag() {
        let mut controller = IndicatorController::with_startup_deadline(
            IndicatorMode::All,
            STARTUP_SETTLEMENT_DEADLINE,
        );
        let r1 = capture_stamp(1, 9, true);
        let r1_report = capture_report(&r1, vec![capture_occupied_domain("space-20")]);
        assert_eq!(
            controller.apply_with_revision(
                projected(&[20, 3], 20),
                None,
                Vec::new(),
                9,
                0,
                None,
                0
            ),
            DriverApply::Applied(1)
        );
        controller.driver_mut().mark_settled();

        // Stable loss: the live topology has no user-Desktop current (a
        // display showing only a fullscreen Space), and the core builds no
        // report for it. Hide instead of holding the stale item forever.
        assert_eq!(
            controller.capture_verdict(
                Some(&r1_report),
                Some(&r1),
                10,
                IndicatorTopologyEvidence::Unreportable,
            ),
            IndicatorCaptureVerdict::Hide
        );
        // Transient join lag: the live topology is still reportable, the
        // matching capture simply has not arrived yet. Keep the existing
        // item painted but disarmed.
        assert_eq!(
            controller.capture_verdict(
                Some(&r1_report),
                Some(&r1),
                10,
                IndicatorTopologyEvidence::Reportable,
            ),
            IndicatorCaptureVerdict::Hold
        );
        // Unreadable/mixed topology is no evidence either way: hold, never
        // fabricate a hide or a paint.
        assert_eq!(
            controller.capture_verdict(
                Some(&r1_report),
                Some(&r1),
                10,
                IndicatorTopologyEvidence::Unknown,
            ),
            IndicatorCaptureVerdict::Hold
        );
        // Before settlement an unreportable topology is already truthful
        // to hide: there is no Desktop row to show.
        let startup = IndicatorController::with_startup_deadline(
            IndicatorMode::All,
            std::time::Duration::from_secs(3600),
        );
        assert_eq!(
            startup.capture_verdict(None, None, 10, IndicatorTopologyEvidence::Unreportable),
            IndicatorCaptureVerdict::Hide
        );
    }

    #[test]
    fn live_topology_evidence_requires_every_current_to_type() {
        use crate::ffi::SlsSpaceType;
        let types = |sid: u64| match sid {
            21 => Some(SlsSpaceType::User),
            900 | 901 => Some(SlsSpaceType::Fullscreen),
            2 => Some(SlsSpaceType::System),
            _ => None,
        };
        assert_eq!(
            indicator_topology_evidence(&[], &types),
            IndicatorTopologyEvidence::Unknown
        );
        assert_eq!(
            indicator_topology_evidence(
                &[crate::ffi::SlsDisplayRow {
                    identifier: None,
                    spaces: vec![21],
                    current: Some(21),
                }],
                &types,
            ),
            IndicatorTopologyEvidence::Reportable
        );
        assert_eq!(
            indicator_topology_evidence(
                &[crate::ffi::SlsDisplayRow {
                    identifier: None,
                    spaces: vec![900],
                    current: Some(900),
                }],
                &types,
            ),
            IndicatorTopologyEvidence::Unreportable
        );
        assert_eq!(
            indicator_topology_evidence(
                &[
                    crate::ffi::SlsDisplayRow {
                        identifier: None,
                        spaces: vec![900],
                        current: Some(900),
                    },
                    crate::ffi::SlsDisplayRow {
                        identifier: None,
                        spaces: vec![901, 21],
                        current: Some(901),
                    },
                ],
                &types,
            ),
            IndicatorTopologyEvidence::Reportable,
            "all currents fullscreen but one retained user Space is reportable"
        );
        assert_eq!(
            indicator_topology_evidence(
                &[crate::ffi::SlsDisplayRow {
                    identifier: None,
                    spaces: vec![900, 77],
                    current: Some(900),
                }],
                &types,
            ),
            IndicatorTopologyEvidence::Reportable,
            "an unreadable homed Space is retained hidden by derive, so a domain is reportable"
        );
        assert_eq!(
            indicator_topology_evidence(
                &[crate::ffi::SlsDisplayRow {
                    identifier: None,
                    spaces: vec![900, 2],
                    current: Some(900),
                }],
                &types,
            ),
            IndicatorTopologyEvidence::Unreportable,
            "only proven non-user Spaces leave no retainable domain"
        );
        assert_eq!(
            indicator_topology_evidence(
                &[crate::ffi::SlsDisplayRow {
                    identifier: None,
                    spaces: vec![21],
                    current: Some(77),
                }],
                &types,
            ),
            IndicatorTopologyEvidence::Unknown,
            "an unreadable current Space is never guessed"
        );
        assert_eq!(
            indicator_topology_evidence(
                &[crate::ffi::SlsDisplayRow {
                    identifier: None,
                    spaces: vec![21],
                    current: None,
                }],
                &types,
            ),
            IndicatorTopologyEvidence::Unknown
        );
    }

    #[test]
    fn driver_teardown_forces_refresh_and_orphans_queued_clicks() {
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(1)
        );
        // Lifecycle teardown (lock/stale/shutdown): the cache is gone so
        // the next good snapshot refreshes from scratch, but the
        // generation advances monotonically — clicks queued before the
        // teardown can never validate against the refresh.
        driver.teardown();
        assert!(driver.needs_tick(9, 0, None), "torn-down cache rebuilds");
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(2)
        );
        let stale = typed_click(2, 3, 1, 9);
        let err = resolve_click(stale, driver.generation(), &[20, 3], 9)
            .expect_err("pre-teardown click refuses after refresh");
        assert!(err.contains("generation"), "{err}");
        // Accepted submissions count; refusals never do.
        driver.click_submitted();
        assert_eq!(driver.clicks(), 1);
    }

    #[test]
    fn driver_off_never_renders_or_queues() {
        let mut driver = IndicatorDriver::new(IndicatorMode::Off);
        assert!(!driver.armed());
        assert!(!driver.needs_tick(9, 0, None));
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 0, None),
            DriverApply::Disarmed
        );
        assert_eq!(driver.updates(), 0);
        assert!(driver.last().is_none());
        assert_eq!(driver.last_trailing(), None);
    }

    #[test]
    fn driver_trailing_slot_rides_the_dedup_key() {
        // Same numbered rows throughout: only the extra slot state moves.
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(1)
        );
        // An identical render with no slot still dedups.
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 1, None),
            DriverApply::Duplicate
        );
        // The slot appearing applies with a new generation (no stale
        // missing segment while the rows read identical).
        let slot = TrailingSlot { position: 3 };
        assert_eq!(
            driver.apply(
                projected(&[20, 3], 20),
                Some((slot, SpaceOccupancy::Occupied)),
                Vec::new(),
                9,
                2,
                None
            ),
            DriverApply::Applied(2)
        );
        assert_eq!(
            driver.last_trailing(),
            Some((slot, SpaceOccupancy::Occupied))
        );
        // Same slot, same occupancy: duplicate again.
        assert_eq!(
            driver.apply(
                projected(&[20, 3], 20),
                Some((slot, SpaceOccupancy::Occupied)),
                Vec::new(),
                9,
                3,
                None
            ),
            DriverApply::Duplicate
        );
        assert_eq!(driver.generation(), 2);
        // Same slot position flipping availability applies (a disabled
        // `+?` must not render as a live `+`).
        assert_eq!(
            driver.apply(
                projected(&[20, 3], 20),
                Some((slot, SpaceOccupancy::Unknown)),
                Vec::new(),
                9,
                4,
                None
            ),
            DriverApply::Applied(3)
        );
        // The slot disappearing applies too.
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 5, None),
            DriverApply::Applied(4)
        );
        assert_eq!(driver.last_trailing(), None);
    }

    #[test]
    fn driver_pager_only_change_applies_without_new_generation() {
        use crate::active_border::SystemAccent;
        use crate::pager::MiniatureDraw;
        // Identical rows throughout: only the pager miniature rows move
        // (focus move or highlight/accent change with steady Spaces).
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(1)
        );
        // A pager-only change retriggers and applies under the SAME
        // generation: the clickable render is unchanged, so queued clicks
        // stay valid across the focus move.
        let mini = MiniatureDraw {
            x: 1.0,
            y: 1.0,
            w: 4.0,
            h: 4.0,
            focused: true,
            border: (0xbd, 0x93, 0xf9),
            fill: (0x49, 0x3a, 0x62),
        };
        let pager = vec![(1usize, vec![mini])];
        assert!(driver.needs_tick(9, 1, None), "observation retriggers");
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, pager.clone(), 9, 1, None),
            DriverApply::Applied(1),
            "pager-only apply keeps the generation"
        );
        assert_eq!(driver.updates(), 2, "pager-only change still pushes");
        assert_eq!(driver.generation(), 1);
        assert_eq!(driver.last_pager(), pager.as_slice());
        let accent = Some(SystemAccent {
            color: (0x11, 0x22, 0x33),
            alpha: 0xC4,
        });
        // A live accent change with steady revision/observations also
        // retriggers (resolved colours move even when nothing else does);
        // the tick recomputes the pager rows under the new accent, so the
        // apply still carries changed rows under the same generation.
        assert!(driver.needs_tick(9, 1, accent), "accent change retriggers");
        let mini_accent = MiniatureDraw {
            border: (0x11, 0x22, 0x33),
            fill: (0x07, 0x0d, 0x14),
            ..mini
        };
        let pager_accent = vec![(1usize, vec![mini_accent])];
        assert_eq!(
            driver.apply(
                projected(&[20, 3], 20),
                None,
                pager_accent.clone(),
                9,
                1,
                accent
            ),
            DriverApply::Applied(1),
            "accent-only apply keeps the generation too"
        );
        assert_eq!(driver.updates(), 3, "accent change still pushes");
        // Steady state stays silent: no trigger, duplicate apply.
        assert!(!driver.needs_tick(9, 1, accent));
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, pager_accent, 9, 1, accent),
            DriverApply::Duplicate
        );
        assert_eq!(driver.updates(), 3, "duplicate never pushes");
        // A queued click from the first render still validates: the
        // generation never moved under the pager-only repaint.
        let click = typed_click(1, 20, 1, 9);
        assert!(
            resolve_click(click, driver.generation(), &[20, 3], 9).is_ok(),
            "queued click survives pager-only repaint"
        );
    }

    #[test]
    fn segment_tooltip_names_current_and_unavailable_slots() {
        assert_eq!(
            segment_tooltip(1, SpaceOccupancy::Occupied, false, true),
            "Space 1: occupied"
        );
        assert_eq!(
            segment_tooltip(2, SpaceOccupancy::Empty, true, true),
            "Space 2: empty, current"
        );
        assert_eq!(
            segment_tooltip(3, SpaceOccupancy::Unknown, false, true),
            "Space 3: unknown"
        );
        assert_eq!(
            segment_tooltip(10, SpaceOccupancy::Empty, false, false),
            "Space 10: empty, no armed select route"
        );
    }

    #[test]
    fn segment_title_marks_unknown_only() {
        // '?' if and only if Unknown: numeric labels otherwise, including
        // past-nine positions and current segments (current is a separate
        // bezel/bold channel, never a title change).
        assert_eq!(segment_title(1, SpaceOccupancy::Occupied), "1");
        assert_eq!(segment_title(2, SpaceOccupancy::Empty), "2");
        assert_eq!(segment_title(2, SpaceOccupancy::Unknown), "2?");
        assert_eq!(segment_title(10, SpaceOccupancy::Empty), "10");
        assert_eq!(segment_title(10, SpaceOccupancy::Unknown), "10?");
        // The readback contract: a live title parses back to its position
        // with the '?' present exactly on Unknown.
        for (position, occupancy) in [
            (1, SpaceOccupancy::Occupied),
            (2, SpaceOccupancy::Empty),
            (3, SpaceOccupancy::Unknown),
        ] {
            let title = segment_title(position, occupancy);
            let (digits, marked) = title
                .strip_suffix('?')
                .map(|digits| (digits, true))
                .unwrap_or((title.as_str(), false));
            assert_eq!(digits.parse::<usize>().expect("numeric stem"), position);
            assert_eq!(marked, occupancy == SpaceOccupancy::Unknown);
        }
    }

    #[test]
    fn slot_columns_advance_dividers_without_creating_targets() {
        // Two slots, a 7pt group divider, then one wide slot: the divider
        // consumes pixels but appears in `slot_columns` with no position.
        let columns = slot_columns(&[
            (Some(1), 26.0),
            (Some(2), 26.0),
            (None, 7.0),
            (Some(3), 44.0),
        ]);
        assert_eq!(
            columns,
            vec![
                SlotColumn {
                    position: Some(1),
                    start: 0.0,
                    width: 26.0
                },
                SlotColumn {
                    position: Some(2),
                    start: 26.0,
                    width: 26.0
                },
                SlotColumn {
                    position: None,
                    start: 52.0,
                    width: 7.0
                },
                SlotColumn {
                    position: Some(3),
                    start: 59.0,
                    width: 44.0
                },
            ]
        );
        assert_eq!(slot_columns_width(&columns), 103.0);
        // Degenerate widths never corrupt later offsets.
        let repaired = slot_columns(&[(Some(1), -3.0), (Some(2), f64::NAN), (Some(3), 5.0)]);
        assert_eq!(repaired[2].start, 0.0);
        assert_eq!(slot_columns_width(&repaired), 5.0);
    }

    #[test]
    fn slot_at_x_maps_edges_and_refuses_gaps() {
        let columns = slot_columns(&[
            (Some(1), 26.0),
            (Some(2), 26.0),
            (None, 7.0),
            (Some(3), 44.0),
        ]);
        let position = |x: f64| slot_at_x(&columns, x).and_then(|slot| slot.position);
        // Exact slot starts and interiors hit their own slot.
        assert_eq!(position(0.0), Some(1));
        assert_eq!(position(12.5), Some(1));
        assert_eq!(position(26.0), Some(1), "shared edge resolves left first");
        assert_eq!(position(26.1), Some(2));
        assert_eq!(
            position(52.0),
            Some(2),
            "slot keeps its inclusive right edge"
        );
        // The divider is a real gap: no target anywhere inside it.
        assert_eq!(position(52.1), None);
        assert_eq!(position(58.9), None);
        // The next group starts immediately after the divider.
        assert_eq!(position(59.0), Some(3));
        assert_eq!(position(103.0), Some(3), "last slot keeps its right edge");
        // Outside the image and non-finite input refuse instead of guessing.
        assert_eq!(position(-0.1), None);
        assert_eq!(position(103.1), None);
        assert_eq!(position(f64::NAN), None);
        assert_eq!(position(f64::INFINITY), None);
        assert_eq!(slot_at_x(&[], 0.0), None);
        // The index form is what the AppKit action uses, so pin it too.
        assert_eq!(slot_index_at_x(&columns, 0.0), Some(0));
        assert_eq!(slot_index_at_x(&columns, 52.0), Some(1));
        assert_eq!(slot_index_at_x(&columns, 52.1), None);
        assert_eq!(slot_index_at_x(&columns, 59.0), Some(3));
        assert_eq!(slot_index_at_x(&columns, f64::NAN), None);
    }

    fn core_workspace(
        id: &str,
        ordinal: u32,
        current: bool,
        occupied: bool,
        trailing: bool,
    ) -> tiler_core::world_presentation::PagerWorkspace {
        tiler_core::world_presentation::PagerWorkspace {
            id: id.to_owned(),
            ordinal,
            label: tiler_core::world_presentation::pager_workspace_label(ordinal),
            current,
            occupied,
            contains_focused: current,
            trailing,
            windows: Vec::new(),
        }
    }

    fn core_desire(
        id: &str,
        output: &str,
        native_binding: Option<&str>,
        trailing: bool,
        order: usize,
    ) -> tiler_core::world_report::WorkspaceDesire {
        let out = tiler_core::directional::OutputId(output.to_owned());
        tiler_core::world_report::WorkspaceDesire {
            id: id.to_owned(),
            output: out.clone(),
            native_binding: native_binding.map(str::to_owned),
            scope: tiler_core::world_report::workspace_authority_scope(&out, id),
            order,
            tiling_mode: tiler_core::world_report::TilingMode::Tiled,
            existence: true,
            hold: None,
            trailing,
        }
    }

    fn core_screen(
        output: &str,
        rows: Vec<tiler_core::world_presentation::PagerWorkspace>,
    ) -> tiler_core::world_presentation::PagerScreen {
        tiler_core::world_presentation::PagerScreen {
            output: output.to_owned(),
            workspaces: rows,
            detached: Vec::new(),
        }
    }

    /// One fresh live native row for the single-output projection tests.
    fn native_row(spaces: &[u64], current: u64) -> crate::workspace_select::SelectionSnapshot {
        desktop_row("display-a", spaces, current)
    }

    fn desktop_row(
        display: &str,
        spaces: &[u64],
        current: u64,
    ) -> crate::workspace_select::SelectionSnapshot {
        crate::workspace_select::SelectionSnapshot {
            detached: None,
            display: display.to_owned(),
            spaces: spaces.to_vec(),
            current,
        }
    }

    /// One fresh live row whose current physical Space is a detached
    /// fullscreen surface on the same display.
    fn detached_row(
        display: &str,
        spaces: &[u64],
        sid: u64,
    ) -> crate::workspace_select::SelectionSnapshot {
        crate::workspace_select::SelectionSnapshot {
            detached: Some(sid),
            display: display.to_owned(),
            spaces: spaces.to_vec(),
            current: sid,
        }
    }

    fn detached_observation(output: &str, sid: u64) -> tiler_core::world_report::NativeObservation {
        let out = tiler_core::directional::OutputId(output.to_owned());
        tiler_core::world_report::NativeObservation {
            output: out.clone(),
            native_order: vec!["space-21".to_owned(), "space-22".to_owned()],
            current_native: None,
            occupancy: Vec::new(),
            current_known: true,
            detached_current: Some(crate::runtime_types::detached_ref(out, sid)),
        }
    }

    fn detached_fact(window: &str, output: &str, sid: u64) -> tiler_core::world_report::WindowFact {
        use tiler_core::world_report::{NativeWorkspaceFact, VisibilityFact, WindowFact};
        let out = tiler_core::directional::OutputId(output.to_owned());
        WindowFact {
            window: tiler_core::directional::WindowId(window.to_owned()),
            output: Some(out.clone()),
            rect: None,
            fullscreen: Some(true),
            maximized: None,
            sticky: None,
            minimized: Some(false),
            hints: None,
            native_workspace: NativeWorkspaceFact::Null,
            host_hidden: None,
            privileged: None,
            managed: None,
            accepts_input: None,
            activation_inhibited: None,
            tool_window: None,
            owned: None,
            transient: None,
            modal: None,
            resizable: None,
            above: None,
            below: None,
            owner: None,
            parent: None,
            role: None,
            app_id: None,
            executable: None,
            process_id: None,
            class: None,
            title: None,
            window_type: None,
            activation_policy: None,
            layer: None,
            shell_surface: None,
            fullscreen_owner: None,
            fullscreen_exitable: None,
            suppression_available: None,
            visibility: VisibilityFact {
                visible: None,
                suppression_owned: None,
            },
            detached_surface: Some(crate::runtime_types::detached_ref(out, sid)),
            home_seed: None,
        }
    }

    fn detached_desire(
        window: &str,
        output: &str,
        workspace: &str,
    ) -> tiler_core::world_report::WindowDesire {
        use tiler_core::world_report::{ScopeAuthority, WindowDesire};
        WindowDesire {
            lifetime: tiler_core::directional::WindowId(window.to_owned()),
            output: tiler_core::directional::OutputId(output.to_owned()),
            workspace: workspace.to_owned(),
            allocation: None,
            effective_frame: None,
            frame_authority: ScopeAuthority::Untouched,
            membership_authority: ScopeAuthority::Untouched,
            floating: false,
            float_origin: None,
            frame_operation: None,
            command_seq: None,
            visibility: None,
            visibility_authority: ScopeAuthority::Untouched,
            state: Vec::new(),
        }
    }

    fn detached_proof(sid: u64, workspace: &str) -> DetachedIndicatorCurrent {
        DetachedIndicatorCurrent {
            output: "out-a".to_owned(),
            sid,
            workspace: workspace.to_owned(),
        }
    }

    fn group_display(cg_id: u32, uuid: &str, x: f64) -> crate::ffi::NsDisplay {
        let frame = crate::ffi::DisplayRect {
            x,
            y: 0.0,
            w: 1440.0,
            h: 900.0,
        };
        crate::ffi::NsDisplay {
            cg_id,
            uuid: Some(uuid.to_owned()),
            frame,
            visible: frame,
            scale: 2.0,
        }
    }

    fn group_row(uuid: &str, spaces: &[u64], current: u64) -> crate::ffi::SlsDisplayRow {
        crate::ffi::SlsDisplayRow {
            identifier: Some(uuid.to_owned()),
            spaces: spaces.to_vec(),
            current: Some(current),
        }
    }

    fn unhomed_stamp() -> FullscreenRenderStamp {
        FullscreenRenderStamp {
            generation: "gen-unhomed".to_owned(),
            revision: 7,
            observation_seq: 3,
        }
    }

    /// Attach pager detached slots `(slot SID, current)` to one screen for
    /// projection tests. Slots are listed in caller order so a test can
    /// deliberately publish them out of native order.
    fn with_detached_slots(
        mut screen: tiler_core::world_presentation::PagerScreen,
        slots: &[(u64, bool)],
    ) -> tiler_core::world_presentation::PagerScreen {
        let out = tiler_core::directional::OutputId(screen.output.clone());
        screen.detached = slots
            .iter()
            .map(
                |(sid, current)| tiler_core::world_presentation::PagerDetachedSlot {
                    surface: crate::runtime_types::detached_ref(out.clone(), *sid),
                    current: *current,
                },
            )
            .collect();
        screen
    }

    fn fullscreen_click(
        row: &IndicatorRow,
        kind: IndicatorClickKind,
        generation: u64,
        revision: u64,
    ) -> IndicatorClick {
        IndicatorClick {
            kind,
            position: row.position,
            expected_sid: row.sid,
            ui_generation: generation,
            topology_revision: revision,
        }
    }

    #[test]
    fn detached_fullscreen_homes_resolve_only_unique_grounded_retained_rows() {
        let native = vec![detached_observation("out-a", 900)];
        let facts = vec![detached_fact("w1", "out-a", 900)];
        let desires = vec![detached_desire("w1", "out-a", "ws-a1")];
        // One grounded member with one homed desire row: the unique home.
        assert_eq!(
            detached_indicator_currents(&native, &facts, &desires),
            vec![DetachedIndicatorCurrent {
                output: "out-a".to_owned(),
                sid: 900,
                workspace: "ws-a1".to_owned(),
            }]
        );
        // Several members of the same surface agreeing on one home: still
        // unique.
        let facts_same = vec![
            detached_fact("w1", "out-a", 900),
            detached_fact("w2", "out-a", 900),
        ];
        let desires_same = vec![
            detached_desire("w1", "out-a", "ws-a1"),
            detached_desire("w2", "out-a", "ws-a1"),
        ];
        assert_eq!(
            detached_indicator_currents(&native, &facts_same, &desires_same).len(),
            1
        );
        // Distinct homes are ambiguous: prove nothing rather than guess.
        let desires_diff = vec![
            detached_desire("w1", "out-a", "ws-a1"),
            detached_desire("w2", "out-a", "ws-a2"),
        ];
        assert!(detached_indicator_currents(&native, &facts_same, &desires_diff).is_empty());
        // A grounded member with no published homed desire row proves
        // nothing (no home is invented).
        assert!(detached_indicator_currents(&native, &facts, &[]).is_empty());
        // Grounding also requires the fact's own output to match the
        // surface's display.
        let mut wrong_output = detached_fact("w1", "out-a", 900);
        wrong_output.output = Some(tiler_core::directional::OutputId("out-b".to_owned()));
        assert!(detached_indicator_currents(&native, &[wrong_output], &desires).is_empty());
        let mut windowed = detached_fact("w1", "out-a", 900);
        windowed.fullscreen = Some(false);
        assert!(detached_indicator_currents(&native, &[windowed], &desires).is_empty());
        // A readable Desktop current is never resolved as detached.
        let mut desktop = detached_observation("out-a", 900);
        desktop.current_native = Some("space-21".to_owned());
        assert!(detached_indicator_currents(&[desktop], &facts, &desires).is_empty());
        // A non-numeric surface id proves nothing for that output.
        let mut opaque = detached_observation("out-a", 900);
        opaque.detached_current = Some(tiler_core::world_report::DetachedRef {
            output: tiler_core::directional::OutputId("out-a".to_owned()),
            surface: tiler_core::ids::DetachedSurfaceId::parse("fullscreen-opaque")
                .expect("valid surface id"),
        });
        assert!(detached_indicator_currents(&[opaque], &facts, &desires).is_empty());
        // Conflicting detached reads for one output prove nothing.
        let mut conflicting_facts = facts.clone();
        conflicting_facts.push(detached_fact("w2", "out-a", 901));
        let mut conflicting_desires = desires.clone();
        conflicting_desires.push(detached_desire("w2", "out-a", "ws-a2"));
        assert!(
            detached_indicator_currents(
                &[
                    detached_observation("out-a", 900),
                    detached_observation("out-a", 901)
                ],
                &conflicting_facts,
                &conflicting_desires,
            )
            .is_empty()
        );
    }

    #[test]
    fn detached_fullscreen_current_keeps_single_display_rows_with_honest_highlight() {
        use crate::runtime_types::InputSemanticAction;
        // A display covered by a detached fullscreen surface: the pager
        // reports every Desktop row non-current (there is no physical
        // Desktop current).
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-a1", 1, false, true, false),
                core_workspace("ws-a2", 2, false, true, false),
            ],
        )];
        let desires = vec![
            core_desire("ws-a1", "out-a", Some("space-21"), false, 0),
            core_desire("ws-a2", "out-a", Some("space-22"), false, 1),
        ];
        let live = detached_row("display-a", &[21, 22], 900);
        // Without the reply's detached-home evidence the detached currency
        // is still real: the live bound Desktop rows stay selectable, but
        // nothing is current and no highlight is invented.
        let unhomed = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
        )
        .expect("unhomed detached currency projects its live bound rows");
        assert!(unhomed.visible);
        assert_eq!(unhomed.title, "");
        assert_eq!(unhomed.rows.len(), 2);
        assert_eq!(
            unhomed.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [21, 22]
        );
        assert!(unhomed.rows.iter().all(|row| !row.current));
        assert!(unhomed.rows.iter().all(|row| !row.detached_current));
        assert!(unhomed.rows.iter().all(|row| row.selectable));
        assert_eq!(unhomed.tiling, None);
        // Current mode cannot show an unproven detached group at all.
        let current = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::Current,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
        )
        .expect("unhomed detached group hides in current mode");
        assert!(!current.visible);
        assert!(current.rows.is_empty());
        assert!(
            current.hidden_reason.as_deref().is_some_and(|reason| {
                reason.contains("no live native Space backs any retained core pager row")
            }),
            "{:?}",
            current.hidden_reason
        );
        // With the exact same-reply proof the rows survive and only the
        // proven home highlights.
        let projection = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[detached_proof(900, "ws-a1")],
        )
        .expect("proven detached home projects");
        assert!(projection.visible);
        assert_eq!(projection.rows.len(), 2);
        assert_eq!(projection.rows[0].position, 1);
        assert_eq!(projection.rows[0].sid, 21);
        assert!(projection.rows[0].current);
        assert!(projection.rows[0].detached_current);
        assert_eq!(projection.rows[0].occupancy, SpaceOccupancy::Occupied);
        assert_eq!(
            projection.rows[0].core.as_ref().expect("core").workspace,
            "ws-a1"
        );
        assert!(!projection.rows[1].current);
        assert!(!projection.rows[1].detached_current);
        assert_eq!(projection.rows[1].sid, 22);
        // No physically current Desktop exists, so the tiling toggle is
        // never offered from the detached home's desire row.
        assert_eq!(projection.tiling, None);
        // The Away/Return destination row keeps its exact-id select.
        let presentation = core_presentation_for(&screens);
        let action = verify_core_row_click(
            core_click_for(&projection.rows[0], 7, 9),
            &projection.rows[0],
            7,
            9,
            "gen-9",
            &presentation,
            &desires,
            "gen-9",
        )
        .expect("detached home row selects");
        assert_eq!(
            action,
            InputSemanticAction::IndicatorSelectWorkspace {
                output: "out-a".to_owned(),
                workspace: "ws-a1".to_owned(),
            }
        );
    }

    #[test]
    fn unhomed_detached_all_disarms_spare_and_current_hides_the_group() {
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-a", 1, false, true, false),
                core_workspace("ws-spare", 2, false, false, true),
            ],
        )];
        let desires = vec![
            core_desire("ws-a", "out-a", Some("space-21"), false, 0),
            core_desire("ws-spare", "out-a", None, true, 1),
        ];
        let live = detached_row("display-a", &[21], 900);
        let projection = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
        )
        .expect("unhomed detached currency keeps the bound row");
        assert!(projection.visible);
        assert_eq!(projection.rows.len(), 2);
        assert!(projection.rows[0].selectable);
        assert!(!projection.rows[0].current);
        assert_eq!(projection.rows[0].sid, 21);
        assert!(projection.rows[1].core.as_ref().expect("core").spare);
        assert!(
            !projection.rows[1].selectable,
            "unhomed detached currency never arms an unbound spare"
        );
        assert!(!projection.rows[1].current);
        assert_eq!(projection.tiling, None);
        // Current mode hides the whole group rather than falling back to
        // the disabled spare.
        let current = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::Current,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
        )
        .expect("unhomed detached group hides in current mode");
        assert!(!current.visible);
        assert!(current.rows.is_empty());
    }

    #[test]
    fn detached_fullscreen_never_invents_desktop_current_from_weak_proof() {
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-a1", 1, false, true, false),
                core_workspace("ws-a2", 2, false, true, false),
            ],
        )];
        let desires = vec![
            core_desire("ws-a1", "out-a", Some("space-21"), false, 0),
            core_desire("ws-a2", "out-a", Some("space-22"), false, 1),
        ];
        let live = detached_row("display-a", &[21, 22], 900);
        let project = |proof: &[DetachedIndicatorCurrent]| {
            project_core_indicator(
                &screens,
                &desires,
                1,
                IndicatorMode::All,
                &|_| SpaceOccupancy::Occupied,
                &|_| None,
                &live,
                proof,
            )
        };
        // A proof for another surface (the live SID moved) is unhomed, not
        // a highlight: the live bound rows stay and nothing reads current.
        let moved = project(&[detached_proof(901, "ws-a1")]).expect("moved proof renders unhomed");
        assert!(moved.visible);
        assert_eq!(moved.title, "");
        assert_eq!(moved.rows.len(), 2);
        assert!(moved.rows.iter().all(|row| !row.current));
        assert!(moved.rows.iter().all(|row| !row.detached_current));
        assert!(moved.rows.iter().all(|row| row.selectable));
        // A proof naming a workspace outside this screen's ring is the
        // same unhomed case.
        let outside =
            project(&[detached_proof(900, "ws-other")]).expect("outside proof renders unhomed");
        assert!(outside.visible);
        assert_eq!(outside.rows.len(), 2);
        assert!(outside.rows.iter().all(|row| !row.current));
        assert!(outside.rows.iter().all(|row| row.selectable));
        // An incoherent live pair (the surface still names a user-ring
        // Space) never uses any proof: the group safe-hides.
        let torn = detached_row("display-a", &[21, 22, 900], 900);
        let torn_projection = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &torn,
            &[detached_proof(900, "ws-a1")],
        )
        .expect("incoherent detached pair hides");
        assert!(!torn_projection.visible);
        // A live row whose current disagrees with its detached surface is
        // equally unprovable.
        let mut torn_current = detached_row("display-a", &[21, 22], 900);
        torn_current.current = 22;
        let torn_projection = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &torn_current,
            &[detached_proof(900, "ws-a1")],
        )
        .expect("torn current hides");
        assert!(!torn_projection.visible);
        // A pager Desktop current plus detached evidence is contradictory:
        // refuse instead of painting a Desktop as current under fullscreen,
        // whether or not the home is proven.
        let contradiction = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-a1", 1, true, true, false),
                core_workspace("ws-a2", 2, false, true, false),
            ],
        )];
        let err = project_core_indicator(
            &contradiction,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[detached_proof(900, "ws-a1")],
        )
        .expect_err("contradictory Desktop current refuses");
        assert!(err.contains("contradicts a pager Desktop current"), "{err}");
        let err = project_core_indicator(
            &contradiction,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
        )
        .expect_err("unhomed detached currency still contradicts a Desktop current");
        assert!(err.contains("contradicts a pager Desktop current"), "{err}");
    }

    #[test]
    fn grouped_projection_carries_geometry_and_menu_remaps_picks() {
        use IndicatorMenuBinding::Workspace;
        // Stacked displays at the same AppKit x with differing
        // heights: the primary (0, 0, h 900) and a shorter one above
        // it (y 300, h 600) whose TOP aligns with the primary top
        // (900 - 900 = 0). The snapshot list is deliberately
        // reversed; grouped projection orders by topology, the
        // shared menu by known top-left origins, so picks must
        // follow the captured positions.
        let mut above = group_display(2, "uuid-b", 0.0);
        above.frame.y = 300.0;
        above.frame.h = 600.0;
        above.visible.y = 300.0;
        above.visible.h = 600.0;
        let ns = vec![above, group_display(1, "uuid-a", 0.0)];
        let rows = vec![
            group_row("uuid-b", &[31, 32], 31),
            group_row("uuid-a", &[21, 22], 21),
        ];
        let user_rows = vec![
            Some(desktop_row("uuid-b", &[31, 32], 31)),
            Some(desktop_row("uuid-a", &[21, 22], 21)),
        ];
        let screens = vec![
            core_screen(
                "macos-display-1",
                vec![
                    core_workspace("ws-a1", 1, true, true, false),
                    core_workspace("ws-a2", 2, false, true, false),
                ],
            ),
            core_screen(
                "macos-display-2",
                vec![
                    core_workspace("ws-b1", 1, true, true, false),
                    core_workspace("ws-b2", 2, false, true, false),
                ],
            ),
        ];
        let desires = vec![
            core_desire("ws-a1", "macos-display-1", Some("space-21"), false, 0),
            core_desire("ws-a2", "macos-display-1", Some("space-22"), false, 1),
            core_desire("ws-b1", "macos-display-2", Some("space-31"), false, 2),
            core_desire("ws-b2", "macos-display-2", Some("space-32"), false, 3),
        ];
        let projection = project_grouped_core_indicator(
            &screens,
            &desires,
            &ns,
            &rows,
            &user_rows,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
        )
        .expect("grouped geometry projection");
        assert!(projection.visible);
        // Strip/producer order is unchanged: primary group first.
        assert_eq!(
            projection
                .rows
                .iter()
                .map(|row| {
                    (
                        row.position,
                        row.core.as_ref().expect("core").workspace.as_str(),
                    )
                })
                .collect::<Vec<_>>(),
            vec![(1, "ws-a1"), (2, "ws-a2"), (3, "ws-b1"), (4, "ws-b2")]
        );
        // Same-cycle snapshot geometry, converted to top-lefts:
        // both tops are y=0, so the primary tie keeps A first (a
        // bottom flip would wrongly order B first at y=-300).
        assert_eq!(
            projection.menu_outputs,
            vec![
                IndicatorMenuOutput {
                    key: "macos-display-1".to_owned(),
                    origin: Some((0, 0)),
                    primary: true,
                },
                IndicatorMenuOutput {
                    key: "macos-display-2".to_owned(),
                    origin: Some((0, 0)),
                    primary: false,
                },
            ]
        );
        let state = IndicatorMenuState::production(None);
        let input = app_menu_input(&projection.rows, None, &state, &projection.menu_outputs);
        assert_eq!(input.outputs[0].origin, Some((0, 0)));
        assert!(input.outputs[0].primary);
        assert_eq!(input.outputs[1].origin, Some((0, 0)));
        assert!(!input.outputs[1].primary);
        let menu = indicator_menu_rows(&input, &projection.rows, None, 7);
        let workspace_rows: Vec<_> = menu
            .iter()
            .filter(|row| matches!(row.binding, Workspace { .. }))
            .collect();
        assert_eq!(
            workspace_rows
                .iter()
                .map(|row| (row.label.as_ref(), row.binding))
                .collect::<Vec<_>>(),
            vec![
                ("Workspace 1", Workspace { position: 1 }),
                ("Workspace 2", Workspace { position: 2 }),
                ("Workspace 1", Workspace { position: 3 }),
                ("Workspace 2", Workspace { position: 4 }),
            ],
            "equal tops: primary first, exact segment picks retained"
        );
        // Raising the shorter display so its top is strictly above
        // the primary top (900 - 1500 = -600) remaps menu order to
        // B-first while every pick stays with its own segment.
        let mut raised = ns.clone();
        raised[0].frame.y = 900.0;
        raised[0].visible.y = 900.0;
        let raised_projection = project_grouped_core_indicator(
            &screens,
            &desires,
            &raised,
            &rows,
            &user_rows,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
        )
        .expect("raised grouped projection");
        assert_eq!(raised_projection.menu_outputs[1].origin, Some((0, -600)));
        let raised_input = app_menu_input(
            &raised_projection.rows,
            None,
            &state,
            &raised_projection.menu_outputs,
        );
        let raised_menu = indicator_menu_rows(&raised_input, &raised_projection.rows, None, 7);
        let raised_picks: Vec<_> = raised_menu
            .iter()
            .filter(|row| matches!(row.binding, Workspace { .. }))
            .map(|row| (row.label.as_ref().to_owned(), row.binding))
            .collect();
        assert_eq!(
            raised_picks,
            vec![
                ("Workspace 1".to_owned(), Workspace { position: 3 }),
                ("Workspace 2".to_owned(), Workspace { position: 4 }),
                ("Workspace 1".to_owned(), Workspace { position: 1 }),
                ("Workspace 2".to_owned(), Workspace { position: 2 }),
            ],
            "raised top remaps menu order, segment picks retained"
        );
    }

    #[test]
    fn detached_fullscreen_grouped_hides_only_the_unproven_group() {
        use crate::runtime_types::InputSemanticAction;
        let ns = vec![
            group_display(1, "uuid-a", 0.0),
            group_display(2, "uuid-b", 1440.0),
        ];
        let rows = vec![
            group_row("uuid-b", &[31, 32], 31),
            group_row("uuid-a", &[21, 22], 900),
        ];
        let user_rows = vec![
            Some(desktop_row("uuid-b", &[31, 32], 31)),
            Some(detached_row("uuid-a", &[21, 22], 900)),
        ];
        let screens = vec![
            core_screen(
                "macos-display-1",
                vec![
                    core_workspace("ws-a1", 1, false, true, false),
                    core_workspace("ws-a2", 2, false, true, false),
                ],
            ),
            core_screen(
                "macos-display-2",
                vec![
                    core_workspace("ws-b1", 1, true, true, false),
                    core_workspace("ws-b2", 2, false, true, false),
                ],
            ),
        ];
        let desires = vec![
            core_desire("ws-a1", "macos-display-1", Some("space-21"), false, 0),
            core_desire("ws-a2", "macos-display-1", Some("space-22"), false, 1),
            core_desire("ws-b1", "macos-display-2", Some("space-31"), false, 2),
            core_desire("ws-b2", "macos-display-2", Some("space-32"), false, 3),
        ];
        let proof = vec![DetachedIndicatorCurrent {
            output: "macos-display-1".to_owned(),
            sid: 900,
            workspace: "ws-a1".to_owned(),
        }];
        let projection = project_grouped_core_indicator(
            &screens,
            &desires,
            &ns,
            &rows,
            &user_rows,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &proof,
        )
        .expect("grouped detached projection");
        assert!(projection.visible);
        // Display order is left-to-right: A's rows first, then B's.
        assert_eq!(projection.rows.len(), 4);
        assert!(projection.rows[0].detached_current);
        assert!(projection.rows[0].current);
        assert!(!projection.rows[1].detached_current);
        assert!(!projection.rows[1].current);
        // The other display keeps its own proven Desktop current unchanged.
        assert!(projection.rows[2].current);
        assert!(!projection.rows[2].detached_current);
        assert_eq!(
            projection.rows[2].core.as_ref().expect("core").workspace,
            "ws-b1"
        );
        assert!(!projection.rows[3].current);
        // Both Away and Return rows keep their exact-id select action.
        let presentation = core_presentation_for(&screens);
        let desktop_rows = [rows[0].clone(), group_row("uuid-a", &[21, 22, 900], 22)];
        let desktop_users = [
            user_rows[0].clone(),
            Some(desktop_row("uuid-a", &[21, 22], 22)),
        ];
        let stale = project_grouped_core_indicator(
            &screens,
            &desires,
            &ns,
            &desktop_rows,
            &desktop_users,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &proof,
        )
        .expect("native Away before its core reply hides only stale display");
        assert_eq!(
            stale.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [31, 32]
        );
        let mut desktop_screens = screens.clone();
        desktop_screens[0].workspaces[1].current = true;
        let away = project_grouped_core_indicator(
            &desktop_screens,
            &desires,
            &ns,
            &desktop_rows,
            &desktop_users,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
        )
        .expect("Away Desktop projection");
        assert_eq!(away.rows.len(), 4);
        assert!(away.rows[1].current && !away.rows[1].detached_current);
        assert!(away.rows[2].current && !away.rows[2].detached_current);
        let away_presentation = core_presentation_for(&desktop_screens);
        for (row, drawn, workspace) in [
            (&projection.rows[1], &presentation, "ws-a2"),
            (&away.rows[0], &away_presentation, "ws-a1"),
        ] {
            let action = verify_core_row_click(
                core_click_for(row, 7, 9),
                row,
                7,
                9,
                "gen-9",
                drawn,
                &desires,
                "gen-9",
            )
            .expect("grouped row selects");
            assert_eq!(
                action,
                InputSemanticAction::IndicatorSelectWorkspace {
                    output: row.core.as_ref().expect("core").output.clone(),
                    workspace: workspace.to_owned(),
                }
            );
        }
        // Without the Home, group A keeps its live bound rows with no
        // current row (never a Desktop current); B still renders its
        // proven rows unchanged.
        let without = project_grouped_core_indicator(
            &screens,
            &desires,
            &ns,
            &rows,
            &user_rows,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
        )
        .expect("unhomed detached group keeps its live bound rows");
        assert!(without.visible);
        assert_eq!(without.rows.len(), 4);
        assert_eq!(
            without.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [21, 22, 31, 32]
        );
        assert!(without.rows[..2].iter().all(|row| !row.current));
        assert!(without.rows[..2].iter().all(|row| !row.detached_current));
        assert!(without.rows[..2].iter().all(|row| row.selectable));
        assert!(without.rows[2].current);
        assert!(!without.rows[2].detached_current);
        assert_eq!(
            without.rows[2].core.as_ref().expect("core").workspace,
            "ws-b1"
        );
        assert_eq!(without.title, "");
        assert_eq!(without.tiling, None);
        // The live bound row still selects its exact core id; unhomed
        // detached currency never disables a bound Desktop action.
        let action = verify_core_row_click(
            core_click_for(&without.rows[0], 7, 9),
            &without.rows[0],
            7,
            9,
            "gen-9",
            &core_presentation_for(&screens),
            &desires,
            "gen-9",
        )
        .expect("unhomed bound row selects");
        assert_eq!(
            action,
            InputSemanticAction::IndicatorSelectWorkspace {
                output: "macos-display-1".to_owned(),
                workspace: "ws-a1".to_owned(),
            }
        );
        // Current mode hides that affected group alone until its Home is
        // proven; the other display's current row still renders.
        let current = project_grouped_core_indicator(
            &screens,
            &desires,
            &ns,
            &rows,
            &user_rows,
            IndicatorMode::Current,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
        )
        .expect("unhomed detached group hides alone in current mode");
        assert!(current.visible);
        assert_eq!(current.rows.len(), 1);
        assert!(current.rows[0].current);
        assert_eq!(
            current.rows[0].core.as_ref().expect("core").workspace,
            "ws-b1"
        );
        // A Desktop live row may reach Away while the cached pager screen
        // still carries no current row. That skips this group alone,
        // regardless of retained proof, and never fails the whole render.
        let stale_without = project_grouped_core_indicator(
            &screens,
            &desires,
            &ns,
            &desktop_rows,
            &desktop_users,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
        )
        .expect("cached no-current screen skips only its group");
        assert_eq!(
            stale_without
                .rows
                .iter()
                .map(|row| row.sid)
                .collect::<Vec<_>>(),
            [31, 32]
        );
        // An incoherent live detached pair (its current disagrees with the
        // surface) is stale evidence: skip that group alone.
        let mut incoherent_row = detached_row("uuid-a", &[21, 22], 900);
        incoherent_row.current = 22;
        let incoherent_users = [user_rows[0].clone(), Some(incoherent_row)];
        let incoherent = project_grouped_core_indicator(
            &screens,
            &desires,
            &ns,
            &rows,
            &incoherent_users,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &proof,
        )
        .expect("incoherent detached group hides alone");
        assert_eq!(
            incoherent
                .rows
                .iter()
                .map(|row| row.sid)
                .collect::<Vec<_>>(),
            [31, 32]
        );
        // A cached pager screen that still names a Desktop current under
        // the live detached surface is contradictory. That group skips
        // locally; the sibling's proven rows still render instead of the
        // whole item failing.
        let mut stale_desktop_screens = screens.clone();
        stale_desktop_screens[0].workspaces[0].current = true;
        let contradiction = project_grouped_core_indicator(
            &stale_desktop_screens,
            &desires,
            &ns,
            &rows,
            &user_rows,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &proof,
        )
        .expect("contradictory detached group skips alone");
        assert_eq!(
            contradiction
                .rows
                .iter()
                .map(|row| row.sid)
                .collect::<Vec<_>>(),
            [31, 32]
        );
    }

    #[test]
    fn grouped_pending_groups_recover_independently_after_zero_post_refusal() {
        use crate::runtime_types::InputSemanticAction;
        // Group A sits in the pending-after-refusal-before-proof shape:
        // its select was refused with no native effect, the core logical
        // current already advanced to ws-a2 at retain time, and no
        // corroborating publication has settled it yet (native current
        // still space 21). The stale fence reads every A row Unknown,
        // unhighlighted and unselectable — no stale dispatch. Sibling
        // group B is healthy throughout (core current ws-b1 == native
        // space 31) and must render identical rows in every phase.
        let ns = vec![
            group_display(1, "uuid-a", 0.0),
            group_display(2, "uuid-b", 1440.0),
        ];
        let rows = vec![
            group_row("uuid-a", &[21, 22], 21),
            group_row("uuid-b", &[31, 32], 31),
        ];
        let user_rows = vec![
            Some(desktop_row("uuid-a", &[21, 22], 21)),
            Some(desktop_row("uuid-b", &[31, 32], 31)),
        ];
        let desires = vec![
            core_desire("ws-a1", "macos-display-1", Some("space-21"), false, 0),
            core_desire("ws-a2", "macos-display-1", Some("space-22"), false, 1),
            core_desire("ws-b1", "macos-display-2", Some("space-31"), false, 2),
            core_desire("ws-b2", "macos-display-2", Some("space-32"), false, 3),
        ];
        let pending_screens = vec![
            core_screen(
                "macos-display-1",
                vec![
                    core_workspace("ws-a1", 1, false, true, false),
                    core_workspace("ws-a2", 2, true, true, false),
                ],
            ),
            core_screen(
                "macos-display-2",
                vec![
                    core_workspace("ws-b1", 1, true, true, false),
                    core_workspace("ws-b2", 2, false, true, false),
                ],
            ),
        ];
        let pending = project_grouped_core_indicator(
            &pending_screens,
            &desires,
            &ns,
            &rows,
            &user_rows,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
        )
        .expect("pending group fenced, healthy sibling renders");
        assert_eq!(pending.rows.len(), 4);
        for row in &pending.rows[..2] {
            assert_eq!(
                row.occupancy,
                SpaceOccupancy::Unknown,
                "pending group Unknown"
            );
            assert!(!row.selectable, "pending group not selectable");
            assert!(!row.current, "pending group holds no highlight");
            assert_eq!(row.sid, 0, "pending group drops its native anchor");
        }
        // Healthy sibling B renders normally in the same phase: proven
        // current highlighted, rows selectable with native anchors.
        assert_eq!(
            pending.rows[2].core.as_ref().expect("core").workspace,
            "ws-b1"
        );
        assert!(pending.rows[2].current, "healthy sibling highlights ws-b1");
        assert_eq!(pending.rows[2].occupancy, SpaceOccupancy::Occupied);
        assert!(pending.rows[2].selectable);
        assert_eq!(pending.rows[2].sid, 31);
        assert!(!pending.rows[3].current);
        assert_eq!(pending.rows[3].occupancy, SpaceOccupancy::Occupied);
        assert!(pending.rows[3].selectable);
        assert_eq!(pending.rows[3].sid, 32);
        let sibling_action = verify_core_row_click(
            core_click_for(&pending.rows[2], 7, 9),
            &pending.rows[2],
            7,
            9,
            "gen-9",
            &core_presentation_for(&pending_screens),
            &desires,
            "gen-9",
        )
        .expect("healthy sibling click selects");
        assert_eq!(
            sibling_action,
            InputSemanticAction::IndicatorSelectWorkspace {
                output: "macos-display-2".to_owned(),
                workspace: "ws-b1".to_owned(),
            }
        );
        // A click on a pending row refuses instead of dispatching.
        let err = verify_core_row_click(
            core_click_for(&pending.rows[0], 7, 9),
            &pending.rows[0],
            7,
            9,
            "gen-9",
            &core_presentation_for(&pending_screens),
            &desires,
            "gen-9",
        )
        .expect_err("pending row click must not dispatch");
        assert!(err.contains("not selectable"), "{err}");
        // Zero-post recovery for group A only: the fresh coherent reply
        // settles A's core current back to the observed ws-a1 (native
        // still space 21). Healthy sibling B is untouched.
        let mut recovered_screens = pending_screens.clone();
        recovered_screens[0].workspaces[0].current = true;
        recovered_screens[0].workspaces[1].current = false;
        let recovered = project_grouped_core_indicator(
            &recovered_screens,
            &desires,
            &ns,
            &rows,
            &user_rows,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
        )
        .expect("recovered group A renders with sibling fenced");
        assert_eq!(recovered.rows.len(), 4);
        assert_eq!(
            recovered.rows[0].core.as_ref().expect("core").workspace,
            "ws-a1"
        );
        assert!(recovered.rows[0].current, "recovered A highlights ws-a1");
        assert_eq!(recovered.rows[0].occupancy, SpaceOccupancy::Occupied);
        assert!(recovered.rows[0].selectable);
        assert_eq!(recovered.rows[0].sid, 21);
        assert!(!recovered.rows[1].current);
        assert_eq!(recovered.rows[1].occupancy, SpaceOccupancy::Occupied);
        assert!(recovered.rows[1].selectable);
        assert_eq!(recovered.rows[1].sid, 22);
        // Healthy sibling B is byte-identical to the pending phase:
        // same highlight, anchors, occupancy and selectability.
        assert_eq!(recovered.rows[2..], pending.rows[2..]);
        // Fresh recovered click selects the exact id; an old-generation
        // click against the same row still refuses as stale.
        let presentation = core_presentation_for(&recovered_screens);
        let action = verify_core_row_click(
            core_click_for(&recovered.rows[0], 7, 9),
            &recovered.rows[0],
            7,
            9,
            "gen-9",
            &presentation,
            &desires,
            "gen-9",
        )
        .expect("fresh recovered row selects");
        assert_eq!(
            action,
            InputSemanticAction::IndicatorSelectWorkspace {
                output: "macos-display-1".to_owned(),
                workspace: "ws-a1".to_owned(),
            }
        );
        let stale_err = verify_core_row_click(
            core_click_for(&recovered.rows[0], 6, 9),
            &recovered.rows[0],
            7,
            9,
            "gen-9",
            &presentation,
            &desires,
            "gen-9",
        )
        .expect_err("old-generation click refuses");
        assert!(stale_err.contains("stale workspace click"), "{stale_err}");
    }

    #[test]
    fn driver_revision_move_reapplies_identical_render_same_generation() {
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 9, 0, None),
            DriverApply::Applied(1)
        );
        // Topology moved but the visible projection/pager/trailing are
        // identical: the same generation must be re-applied so the native
        // segments re-anchor their click freshness fence.
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 10, 0, None),
            DriverApply::Applied(1)
        );
        assert_eq!(driver.generation(), 1);
        assert_eq!(driver.updates(), 2);
        // Steady revision is a true duplicate: nothing pushes.
        assert_eq!(
            driver.apply(projected(&[20, 3], 20), None, Vec::new(), 10, 0, None),
            DriverApply::Duplicate
        );
        assert_eq!(driver.updates(), 2);
        // A click queued at the old revision still refuses: the move is
        // real topology drift, not something the repaint hides.
        assert!(resolve_click(typed_click(1, 20, 1, 9), 1, &[20, 3], 10).is_err());
    }

    #[test]
    fn core_rows_follow_core_order_ids_and_ordinals_not_native_positions() {
        // Skew: native SIDs [20, 10] but core ordinals [1, 2] on ids
        // ws-a/ws-b. Rows must carry CORE ordinals/ids in core order.
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-a", 1, true, true, false),
                core_workspace("ws-b", 2, false, false, false),
            ],
        )];
        let desires = vec![
            core_desire("ws-a", "out-a", Some("space-20"), false, 0),
            core_desire("ws-b", "out-a", Some("space-10"), false, 1),
        ];
        let projection = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Empty,
            &|_| None,
            &native_row(&[20, 10], 20),
            &[],
        )
        .expect("provable core row projects");
        assert!(projection.visible);
        assert_eq!(projection.title, "1");
        assert_eq!(projection.rows.len(), 2);
        assert_eq!(projection.rows[0].position, 1);
        assert_eq!(projection.rows[0].sid, 20);
        assert!(projection.rows[0].current);
        assert_eq!(projection.rows[0].occupancy, SpaceOccupancy::Occupied);
        assert_eq!(
            projection.rows[0].core.as_ref().expect("core").workspace,
            "ws-a"
        );
        assert_eq!(projection.rows[1].position, 2);
        assert_eq!(projection.rows[1].sid, 10);
        assert!(!projection.rows[1].current);
        assert_eq!(projection.rows[1].occupancy, SpaceOccupancy::Empty);
        assert_eq!(
            projection.rows[1].core.as_ref().expect("core").workspace,
            "ws-b"
        );
        // Click identity targets the exact core id, never a native slot:
        // generation/revision fences pass here, mismatch refuses.
        let click = IndicatorClick {
            kind: IndicatorClickKind::Numbered,
            position: 2,
            expected_sid: 10,
            ui_generation: 7,
            topology_revision: 9,
        };
        assert!(resolve_core_click(click, 7, 9).is_ok());
        assert!(resolve_core_click(click, 8, 9).is_err());
        assert!(resolve_core_click(click, 7, 10).is_err());
    }

    fn core_click_harness() -> (
        Vec<tiler_core::world_presentation::PagerScreen>,
        Vec<tiler_core::world_report::WorkspaceDesire>,
        Vec<IndicatorRow>,
    ) {
        // Two coherent core rows: bound ordinary ws-a plus trailing spare
        // ws-spare, projected through the production projector.
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-a", 1, true, true, false),
                core_workspace("ws-spare", 2, false, false, true),
            ],
        )];
        let desires = vec![
            core_desire("ws-a", "out-a", Some("space-20"), false, 0),
            core_desire("ws-spare", "out-a", None, true, 1),
        ];
        let projection = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[20], 20),
            &[],
        )
        .expect("provable core rows project");
        assert_eq!(projection.rows.len(), 2);
        assert!(projection.rows[0].selectable);
        assert!(projection.rows[1].selectable);
        assert!(projection.rows[1].core.as_ref().expect("core").spare);
        (screens, desires, projection.rows)
    }

    fn core_click_for(row: &IndicatorRow, generation: u64, revision: u64) -> IndicatorClick {
        IndicatorClick {
            kind: IndicatorClickKind::Numbered,
            position: row.position,
            expected_sid: row.sid,
            ui_generation: generation,
            topology_revision: revision,
        }
    }

    fn core_presentation_for(
        screens: &[tiler_core::world_presentation::PagerScreen],
    ) -> tiler_core::world_report::WorldPresentationV4 {
        let mut base = crate::runtime::empty_world_presentation_v4();
        base.pager = screens.to_vec();
        base
    }

    #[test]
    fn core_click_verifier_selects_exact_id_on_coherent_snapshot() {
        use crate::runtime_types::InputSemanticAction;
        let (screens, desires, rows) = core_click_harness();
        let presentation = core_presentation_for(&screens);
        // Bound ordinary row selects its exact core id.
        let action = verify_core_row_click(
            core_click_for(&rows[0], 7, 9),
            &rows[0],
            7,
            9,
            "gen-9",
            &presentation,
            &desires,
            "gen-9",
        )
        .expect("coherent bound click selects");
        assert_eq!(
            action,
            InputSemanticAction::IndicatorSelectWorkspace {
                output: "out-a".to_owned(),
                workspace: "ws-a".to_owned(),
            }
        );
        // Trailing spare row selects its exact spare id, never a
        // positional reinterpretation and never a trailing-create route.
        let spare_action = verify_core_row_click(
            core_click_for(&rows[1], 7, 9),
            &rows[1],
            7,
            9,
            "gen-9",
            &presentation,
            &desires,
            "gen-9",
        )
        .expect("coherent spare click selects");
        assert_eq!(
            spare_action,
            InputSemanticAction::IndicatorSelectWorkspace {
                output: "out-a".to_owned(),
                workspace: "ws-spare".to_owned(),
            }
        );
    }

    #[test]
    fn core_click_verifier_refuses_disabled_rows_and_forged_payloads() {
        let (screens, desires, rows) = core_click_harness();
        let presentation = core_presentation_for(&screens);
        // Forged payload: position names another rendered row.
        let mut wrong_position = core_click_for(&rows[1], 7, 9);
        wrong_position.position = rows[0].position;
        assert!(
            verify_core_row_click(
                wrong_position,
                &rows[1],
                7,
                9,
                "gen-9",
                &presentation,
                &desires,
                "gen-9",
            )
            .is_err()
        );
        // Forged payload: anchor SID does not match the rendered row.
        let mut wrong_sid = core_click_for(&rows[1], 7, 9);
        wrong_sid.expected_sid = rows[1].sid + 1;
        assert!(
            verify_core_row_click(
                wrong_sid,
                &rows[1],
                7,
                9,
                "gen-9",
                &presentation,
                &desires,
                "gen-9",
            )
            .is_err()
        );
        // Disabled past-nine row refuses even with a coherent snapshot: the
        // projector marks ordinal 10 unselectable and the verifier enforces
        // both the range and the rendered flag.
        let ids: Vec<String> = (1u32..=10)
            .map(|ordinal| format!("ws-wide-{ordinal}"))
            .collect();
        let bindings: Vec<String> = (0..10)
            .map(|index| format!("space-{}", 30 + index))
            .collect();
        let wide_rows: Vec<tiler_core::world_presentation::PagerWorkspace> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let ordinal = (index + 1) as u32;
                core_workspace(id, ordinal, ordinal == 1, false, false)
            })
            .collect();
        let wide_desires: Vec<tiler_core::world_report::WorkspaceDesire> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| core_desire(id, "out-a", Some(&bindings[index]), false, index))
            .collect();
        let wide_screens = vec![core_screen("out-a", wide_rows)];
        let wide_projection = project_core_indicator(
            &wide_screens,
            &wide_desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&(30u64..40).collect::<Vec<_>>(), 30),
            &[],
        )
        .expect("ten core rows project");
        assert_eq!(wide_projection.rows.len(), 10);
        let past_nine = &wide_projection.rows[9];
        assert_eq!(past_nine.position, 10);
        assert!(!past_nine.selectable, "ordinal 10 never arms");
        let wide_presentation = core_presentation_for(&wide_screens);
        assert!(
            verify_core_row_click(
                core_click_for(past_nine, 7, 9),
                past_nine,
                7,
                9,
                "gen-9",
                &wide_presentation,
                &wide_desires,
                "gen-9",
            )
            .is_err()
        );
        // Pending unbound non-spare rows have no live native Space to
        // prove them: the projection drops them instead of painting a
        // phantom number, and the verifier still refuses any unbound row
        // that manages to reach it.
        let pending_screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-1", 1, true, true, false),
                core_workspace("ws-pending", 2, false, false, false),
            ],
        )];
        let pending_desires = vec![
            core_desire("ws-1", "out-a", Some("space-11"), false, 0),
            core_desire("ws-pending", "out-a", None, false, 1),
        ];
        let pending_projection = project_core_indicator(
            &pending_screens,
            &pending_desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[11], 11),
            &[],
        )
        .expect("live core row projects");
        assert_eq!(pending_projection.rows.len(), 1);
        assert!(
            pending_projection
                .rows
                .iter()
                .all(|row| { row.core.as_ref().expect("core row").workspace != "ws-pending" })
        );
        let pending = IndicatorRow {
            position: 2,
            ordinal: 2,
            sid: 0,
            current: false,
            detached_current: false,
            occupancy: SpaceOccupancy::Unknown,
            selectable: true,
            representative: None,
            core: Some(CoreRowTarget {
                output: "out-a".to_owned(),
                workspace: "ws-pending".to_owned(),
                native_binding: None,
                spare: false,
            }),
            fullscreen: None,
        };
        let pending_presentation = core_presentation_for(&pending_screens);
        assert!(
            verify_core_row_click(
                core_click_for(&pending, 7, 9),
                &pending,
                7,
                9,
                "gen-9",
                &pending_presentation,
                &pending_desires,
                "gen-9",
            )
            .is_err()
        );
    }

    #[test]
    fn core_click_verifier_fences_generation_binding_and_pager() {
        let (screens, desires, rows) = core_click_harness();
        let presentation = core_presentation_for(&screens);
        let check = |click: IndicatorClick,
                     rendered: &IndicatorRow,
                     current_generation: u64,
                     fresh_revision: u64,
                     render_core_generation: &str,
                     presentation: &tiler_core::world_report::WorldPresentationV4,
                     desires: &[tiler_core::world_report::WorkspaceDesire],
                     snapshot_generation: &str| {
            verify_core_row_click(
                click,
                rendered,
                current_generation,
                fresh_revision,
                render_core_generation,
                presentation,
                desires,
                snapshot_generation,
            )
        };
        // UI generation drift refuses.
        assert!(
            check(
                core_click_for(&rows[1], 7, 9),
                &rows[1],
                8,
                9,
                "gen-9",
                &presentation,
                &desires,
                "gen-9",
            )
            .is_err()
        );
        // Topology revision drift refuses.
        assert!(
            check(
                core_click_for(&rows[1], 7, 9),
                &rows[1],
                7,
                10,
                "gen-9",
                &presentation,
                &desires,
                "gen-9",
            )
            .is_err()
        );
        // Core generation moved after render refuses.
        assert!(
            check(
                core_click_for(&rows[1], 7, 9),
                &rows[1],
                7,
                9,
                "gen-9",
                &presentation,
                &desires,
                "gen-10",
            )
            .is_err()
        );
        // Rendered workspace no longer desired refuses.
        let vanished_desires: Vec<tiler_core::world_report::WorkspaceDesire> = desires
            .iter()
            .filter(|row| row.id != "ws-spare")
            .cloned()
            .collect();
        assert!(
            check(
                core_click_for(&rows[1], 7, 9),
                &rows[1],
                7,
                9,
                "gen-9",
                &presentation,
                &vanished_desires,
                "gen-9",
            )
            .is_err()
        );
        // Native binding arrived under the click (None -> Some) refuses.
        let mut arrived = desires.clone();
        arrived[1].native_binding = Some("space-99".to_owned());
        assert!(
            check(
                core_click_for(&rows[1], 7, 9),
                &rows[1],
                7,
                9,
                "gen-9",
                &presentation,
                &arrived,
                "gen-9",
            )
            .is_err()
        );
        // Native binding moved under the click refuses.
        let mut moved = desires.clone();
        moved[0].native_binding = Some("space-21".to_owned());
        assert!(
            check(
                core_click_for(&rows[0], 7, 9),
                &rows[0],
                7,
                9,
                "gen-9",
                &presentation,
                &moved,
                "gen-9",
            )
            .is_err()
        );
        // Trailing designation flipped under the click refuses.
        let mut flipped = desires.clone();
        flipped[1].trailing = false;
        assert!(
            check(
                core_click_for(&rows[1], 7, 9),
                &rows[1],
                7,
                9,
                "gen-9",
                &presentation,
                &flipped,
                "gen-9",
            )
            .is_err()
        );
        // Pager row vanished refuses.
        let shrunk_screens = vec![core_screen(
            "out-a",
            vec![core_workspace("ws-a", 1, true, true, false)],
        )];
        let shrunk_presentation = core_presentation_for(&shrunk_screens);
        assert!(
            check(
                core_click_for(&rows[1], 7, 9),
                &rows[1],
                7,
                9,
                "gen-9",
                &shrunk_presentation,
                &desires,
                "gen-9",
            )
            .is_err()
        );
        // Pager trailing marker lost refuses.
        let mut unmarked = screens.clone();
        for workspace in &mut unmarked[0].workspaces {
            workspace.trailing = false;
        }
        let unmarked_presentation = core_presentation_for(&unmarked);
        assert!(
            check(
                core_click_for(&rows[1], 7, 9),
                &rows[1],
                7,
                9,
                "gen-9",
                &unmarked_presentation,
                &desires,
                "gen-9",
            )
            .is_err()
        );
    }

    #[test]
    fn core_spare_renders_ordinal_and_selects_while_orphan_unbound_rows_drop() {
        // ws-spare: pager trailing + desire trailing + None binding = spare.
        // ws-pending: non-tail None binding = orphan with no live native
        // Space, so it never renders. ws-bound-trailing: bound trailing row
        // is ordinary bound.
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-1", 1, true, true, false),
                core_workspace("ws-pending", 2, false, false, false),
                core_workspace("ws-bound-tail", 3, false, true, true),
                core_workspace("ws-spare", 4, false, false, true),
            ],
        )];
        let desires = vec![
            core_desire("ws-1", "out-a", Some("space-11"), false, 0),
            core_desire("ws-pending", "out-a", None, false, 1),
            core_desire("ws-bound-tail", "out-a", Some("space-13"), true, 2),
            core_desire("ws-spare", "out-a", None, true, 3),
        ];
        let projection = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[11, 13], 11),
            &[],
        )
        .expect("provable core row projects");
        assert_eq!(projection.rows.len(), 3);
        assert!(
            projection
                .rows
                .iter()
                .all(|row| row.core.as_ref().expect("core").workspace != "ws-pending")
        );
        assert_eq!(
            projection
                .rows
                .iter()
                .map(|row| (row.position, row.ordinal))
                .collect::<Vec<_>>(),
            vec![(1, 1), (2, 3), (3, 4)],
            "painted slots stay contiguous while ordinals stay core truth"
        );
        let spare = &projection.rows[2];
        assert_eq!(spare.ordinal, 4);
        assert!(spare.core.as_ref().expect("core").spare);
        assert!(spare.selectable, "spare selects like a bound row");
        assert_eq!(spare.occupancy, SpaceOccupancy::Unknown);
        // Ordinal title, never '+'/'?'-plus: the segment title helper
        // renders the core ordinal with the Unknown suffix only.
        assert_eq!(
            segment_title(spare.ordinal, spare.occupancy),
            "4?",
            "spare renders its core ordinal, never a plus marker"
        );
        assert!(!segment_title(spare.ordinal, spare.occupancy).contains('+'));
        let bound_tail = &projection.rows[1];
        assert!(!bound_tail.core.as_ref().expect("core").spare);
        assert!(bound_tail.selectable, "bound trailing is ordinary");
        assert_eq!(bound_tail.sid, 13);
    }

    #[test]
    fn single_output_drops_vanished_and_orphan_rows_against_live_row() {
        // Fresh native row [13, 11]: core rows 11 (current) and 13 remain,
        // the vanished binding 12 and the orphan unbound non-spare drop,
        // and the explicit spare survives. Only the live row decides.
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-live", 1, true, true, false),
                core_workspace("ws-gone", 2, false, false, false),
                core_workspace("ws-other", 3, false, false, false),
                core_workspace("ws-orphan", 4, false, false, false),
                core_workspace("ws-spare", 5, false, false, true),
            ],
        )];
        let desires = vec![
            core_desire("ws-live", "out-a", Some("space-11"), false, 0),
            core_desire("ws-gone", "out-a", Some("space-12"), false, 1),
            core_desire("ws-other", "out-a", Some("space-13"), false, 2),
            core_desire("ws-orphan", "out-a", None, false, 3),
            core_desire("ws-spare", "out-a", None, true, 4),
        ];
        let projection = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[13, 11], 11),
            &[],
        )
        .expect("live rows project");
        assert!(projection.visible);
        assert_eq!(
            projection
                .rows
                .iter()
                .map(|row| (
                    row.position,
                    row.ordinal,
                    row.core.as_ref().expect("core").workspace.as_str(),
                ))
                .collect::<Vec<_>>(),
            vec![(1, 1, "ws-live"), (2, 3, "ws-other"), (3, 5, "ws-spare")],
            "phantom rows drop and painted slots stay contiguous"
        );
        assert_eq!(projection.title, "1");
        // The surviving live row still targets its exact core id.
        let other = &projection.rows[1];
        let presentation = core_presentation_for(&screens);
        assert_eq!(
            verify_core_row_click(
                core_click_for(other, 7, 9),
                other,
                7,
                9,
                "gen-9",
                &presentation,
                &desires,
                "gen-9",
            )
            .expect("live row verifies"),
            InputSemanticAction::IndicatorSelectWorkspace {
                output: "out-a".to_owned(),
                workspace: "ws-other".to_owned(),
            }
        );
        // A vanished core current never keeps a stale highlight: the
        // single-output screen safe-hides instead.
        let hidden = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[13], 13),
            &[],
        )
        .expect("unprovable current hides");
        assert!(!hidden.visible);
        assert!(
            hidden
                .hidden_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("current")),
            "{:?}",
            hidden.hidden_reason
        );
    }

    #[test]
    fn core_click_verifier_selects_bound_trailing_ordinary() {
        // Bound trailing projects ordinary (spare=false) with both raw
        // markers true: the exact-id click must succeed, and a bound
        // marker role flip to ordinary (both markers false, same binding)
        // stays effective-spare false and must not refuse.
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-1", 1, true, true, false),
                core_workspace("ws-bound-tail", 2, false, false, true),
                core_workspace("ws-spare", 3, false, false, true),
            ],
        )];
        let desires = vec![
            core_desire("ws-1", "out-a", Some("space-11"), false, 0),
            core_desire("ws-bound-tail", "out-a", Some("space-13"), true, 1),
            core_desire("ws-spare", "out-a", None, true, 2),
        ];
        let projection = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[11, 13], 11),
            &[],
        )
        .expect("bound trailing projects");
        let bound_tail = &projection.rows[1];
        assert!(!bound_tail.core.as_ref().expect("core").spare);
        assert!(bound_tail.selectable, "bound trailing is ordinary");
        let presentation = core_presentation_for(&screens);
        verify_core_row_click(
            core_click_for(bound_tail, 7, 9),
            bound_tail,
            7,
            9,
            "gen-9",
            &presentation,
            &desires,
            "gen-9",
        )
        .expect("bound trailing exact-id click selects");
        // Bound markers flip to ordinary (both false, binding stable):
        // effective spare stays false, click still selects the same id.
        let mut ordinary_desires = desires.clone();
        ordinary_desires[1].trailing = false;
        let mut ordinary_screens = screens.clone();
        ordinary_screens[0].workspaces[1].trailing = false;
        let ordinary_presentation = core_presentation_for(&ordinary_screens);
        verify_core_row_click(
            core_click_for(bound_tail, 7, 9),
            bound_tail,
            7,
            9,
            "gen-9",
            &ordinary_presentation,
            &ordinary_desires,
            "gen-9",
        )
        .expect("bound trailing->ordinary marker flip stays ordinary");
        // Unbound spare still fences: marker loss refuses.
        let spare = &projection.rows[2];
        let mut lost = screens.clone();
        lost[0].workspaces[2].trailing = false;
        assert!(
            verify_core_row_click(
                core_click_for(spare, 7, 9),
                spare,
                7,
                9,
                "gen-9",
                &core_presentation_for(&lost),
                &desires,
                "gen-9",
            )
            .is_err(),
            "unbound spare pager marker loss still refuses"
        );
        // Unbound spare still fences: binding arrival refuses.
        let mut bound = desires.clone();
        bound[2].native_binding = Some("space-99".to_owned());
        assert!(
            verify_core_row_click(
                core_click_for(spare, 7, 9),
                spare,
                7,
                9,
                "gen-9",
                &presentation,
                &bound,
                "gen-9",
            )
            .is_err(),
            "unbound spare binding arrival still refuses"
        );
    }

    #[test]
    fn core_occupancy_is_authoritative_over_host_summary() {
        // Core occupied=true beats a host Empty; core false beats host
        // Occupied; host Unknown still styles Unknown.
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-occ", 1, true, true, false),
                core_workspace("ws-empty", 2, false, false, false),
                core_workspace("ws-unk", 3, false, true, false),
            ],
        )];
        let desires = vec![
            core_desire("ws-occ", "out-a", Some("space-21"), false, 0),
            core_desire("ws-empty", "out-a", Some("space-22"), false, 1),
            core_desire("ws-unk", "out-a", Some("space-23"), false, 2),
        ];
        let occupancy_of = |sid: u64| match sid {
            21 => SpaceOccupancy::Empty,
            22 => SpaceOccupancy::Occupied,
            23 => SpaceOccupancy::Unknown,
            _ => SpaceOccupancy::Unknown,
        };
        let projection = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &occupancy_of,
            &|_| None,
            &native_row(&[21, 22, 23], 21),
            &[],
        )
        .expect("projects");
        assert_eq!(projection.rows[0].occupancy, SpaceOccupancy::Occupied);
        assert_eq!(projection.rows[1].occupancy, SpaceOccupancy::Empty);
        assert_eq!(projection.rows[2].occupancy, SpaceOccupancy::Unknown);
    }

    #[test]
    fn core_projection_hides_without_pager_and_gates_modes() {
        // No screens: hidden, never guessed. Empty pager screen: hidden.
        let hidden = project_core_indicator(
            &[],
            &[],
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[11], 11),
            &[],
        )
        .expect("hidden projects");
        assert!(!hidden.visible);
        let empty_screen = vec![core_screen("out-a", Vec::new())];
        let hidden_empty = project_core_indicator(
            &empty_screen,
            &[],
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[11], 11),
            &[],
        )
        .expect("hidden projects");
        assert!(!hidden_empty.visible);
        // Mode gates: Off hides; Current keeps current plus spare only.
        let screens = vec![core_screen(
            "out-a",
            vec![
                core_workspace("ws-1", 1, true, true, false),
                core_workspace("ws-2", 2, false, false, false),
                core_workspace("ws-spare", 3, false, false, true),
            ],
        )];
        let desires = vec![
            core_desire("ws-1", "out-a", Some("space-11"), false, 0),
            core_desire("ws-2", "out-a", Some("space-12"), false, 1),
            core_desire("ws-spare", "out-a", None, true, 2),
        ];
        let off = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::Off,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[11, 12], 11),
            &[],
        )
        .expect("off projects hidden");
        assert!(!off.visible);
        let current = project_core_indicator(
            &screens,
            &desires,
            1,
            IndicatorMode::Current,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[11, 12], 11),
            &[],
        )
        .expect("current projects");
        assert_eq!(current.rows.len(), 2);
        assert!(current.rows.iter().any(|row| row.current));
        assert!(
            current
                .rows
                .iter()
                .any(|row| row.core.as_ref().expect("core").spare)
        );
        // Multi-display and malformed bindings stay safe: a malformed Some
        // binding names no native Space and drops rather than guessing a
        // desktop or painting a phantom row.
        let malformed_desires = vec![
            core_desire("ws-1", "out-a", Some("space-11"), false, 0),
            core_desire("ws-2", "out-a", Some("bogus"), false, 1),
            core_desire("ws-spare", "out-a", None, true, 2),
        ];
        let malformed = project_core_indicator(
            &screens,
            &malformed_desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[11], 11),
            &[],
        )
        .expect("projects");
        assert_eq!(malformed.rows.len(), 2);
        assert!(
            malformed
                .rows
                .iter()
                .all(|row| row.core.as_ref().expect("core").workspace != "ws-2")
        );
        assert!(malformed.rows[1].core.as_ref().expect("core").spare);
        let multi = project_core_indicator(
            &screens,
            &desires,
            2,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &native_row(&[11, 12], 11),
            &[],
        )
        .expect("multi projects hidden");
        assert!(!multi.visible);
    }

    #[test]
    fn unhomed_slots_place_in_native_order_and_respect_modes_single_display() {
        use crate::ffi::SlsSpaceType;
        use crate::runtime_types::InputSemanticAction;
        // The pager publishes the adjacent slots reversed; the fresh
        // native row alone decides their order.
        let desktop_screens = vec![with_detached_slots(
            core_screen(
                "out-a",
                vec![
                    core_workspace("ws-a1", 1, true, true, false),
                    core_workspace("ws-a2", 2, false, true, false),
                ],
            ),
            &[(901, false), (900, false)],
        )];
        let detached_screens = vec![with_detached_slots(
            core_screen(
                "out-a",
                vec![
                    core_workspace("ws-a1", 1, false, true, false),
                    core_workspace("ws-a2", 2, false, true, false),
                ],
            ),
            &[(900, true), (901, false)],
        )];
        let desires = vec![
            core_desire("ws-a1", "out-a", Some("space-21"), false, 0),
            core_desire("ws-a2", "out-a", Some("space-22"), false, 1),
        ];
        let types = |sid: u64| match sid {
            900 | 901 => Some(SlsSpaceType::Fullscreen),
            21 | 22 => Some(SlsSpaceType::User),
            _ => None,
        };
        let live = native_row(&[21, 22], 21);
        let full = [21u64, 900, 901, 22];
        let all = project_core_indicator_with_unhomed(
            &desktop_screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
            &full,
            &unhomed_stamp(),
            &types,
        )
        .expect("native-ordered fullscreen slots project");
        assert!(all.visible);
        assert_eq!(
            all.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [21, 900, 901, 22]
        );
        assert_eq!(
            all.rows.iter().map(|row| row.position).collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        for (row, surface) in all.rows[1..3]
            .iter()
            .zip(["fullscreen-900", "fullscreen-901"])
        {
            assert_eq!(row.ordinal, 0, "a fullscreen slot carries no ordinal");
            assert_eq!(row.occupancy, SpaceOccupancy::Occupied);
            assert!(row.selectable);
            assert!(!row.current);
            assert!(row.core.is_none());
            let target = row.fullscreen.as_ref().expect("fullscreen identity");
            assert_eq!(target.output, "out-a");
            assert_eq!(target.surface, surface);
            assert_eq!(target.sid, row.sid);
            assert_eq!(
                target.stamp,
                unhomed_stamp(),
                "the slot binds the exact reply stamp"
            );
        }
        assert!(all.rows[0].current);
        // The off-current slot is a live exact-surface click target.
        let action = verify_fullscreen_slot_click(
            fullscreen_click(&all.rows[2], IndicatorClickKind::Fullscreen, 7, 9),
            &all.rows[2],
            7,
            9,
            &full,
            Some(SlsSpaceType::Fullscreen),
        )
        .expect("off-current slot selects its exact surface");
        assert_eq!(
            action,
            InputSemanticAction::IndicatorSelectFullscreenSlot {
                output: "out-a".to_owned(),
                surface: "fullscreen-901".to_owned(),
                rendered_generation: "gen-unhomed".to_owned(),
                rendered_revision: 7,
                rendered_observation_seq: 3,
            }
        );
        // The numbered Desktop row is unchanged by the slot presence.
        let numbered = verify_core_row_click(
            core_click_for(&all.rows[0], 7, 9),
            &all.rows[0],
            7,
            9,
            "gen-9",
            &core_presentation_for(&desktop_screens),
            &desires,
            "gen-9",
        )
        .expect("numbered row keeps its exact-id select");
        assert_eq!(
            numbered,
            InputSemanticAction::IndicatorSelectWorkspace {
                output: "out-a".to_owned(),
                workspace: "ws-a1".to_owned(),
            }
        );
        // `Current` shows only the proved Desktop current: no off-current
        // fullscreen glyph is invented.
        let current = project_core_indicator_with_unhomed(
            &desktop_screens,
            &desires,
            1,
            IndicatorMode::Current,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
            &full,
            &unhomed_stamp(),
            &types,
        )
        .expect("current mode hides off-current slots");
        assert_eq!(
            current.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [21]
        );
        // An unhomed detached current: the one current slot earns the
        // highlight in both modes and is not actionable; its sibling stays
        // selectable in `All`.
        let live_detached = detached_row("display-a", &[21, 22], 900);
        let detached_all = project_core_indicator_with_unhomed(
            &detached_screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live_detached,
            &[],
            &full,
            &unhomed_stamp(),
            &types,
        )
        .expect("detached current group keeps every slot");
        assert_eq!(
            detached_all
                .rows
                .iter()
                .map(|row| row.sid)
                .collect::<Vec<_>>(),
            [21, 900, 901, 22]
        );
        let current_slot = &detached_all.rows[1];
        assert!(current_slot.current);
        assert!(
            current_slot.selectable,
            "the current slot renders at full contrast and accepts a benign no-op click"
        );
        assert!(detached_all.rows[2].selectable);
        assert!(!detached_all.rows[2].current);
        for row in [0usize, 2] {
            assert!(!detached_all.rows[row].current);
        }
        let current = project_core_indicator_with_unhomed(
            &detached_screens,
            &desires,
            1,
            IndicatorMode::Current,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live_detached,
            &[],
            &full,
            &unhomed_stamp(),
            &types,
        )
        .expect("current mode shows only the current fullscreen slot");
        assert_eq!(
            current.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [900]
        );
        assert!(current.rows[0].current);
        assert!(current.rows[0].fullscreen.is_some());
        // Exit: a slot whose SID left the fresh native row disappears
        // instead of leaving a stale glyph or click target.
        let exited = project_core_indicator_with_unhomed(
            &desktop_screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
            &[21u64, 900, 22],
            &unhomed_stamp(),
            &types,
        )
        .expect("exited slot drops alone");
        assert_eq!(
            exited.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [21, 900, 22]
        );
        // Retyped: a slot whose SID no longer reads Fullscreen is dropped
        // exactly like an exit.
        let retyped = |sid: u64| match sid {
            900 | 901 => Some(SlsSpaceType::User),
            21 | 22 => Some(SlsSpaceType::User),
            _ => None,
        };
        let retyped_projection = project_core_indicator_with_unhomed(
            &desktop_screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
            &full,
            &unhomed_stamp(),
            &retyped,
        )
        .expect("retyped slots drop");
        assert_eq!(
            retyped_projection
                .rows
                .iter()
                .map(|row| row.sid)
                .collect::<Vec<_>>(),
            [21, 22]
        );
    }

    #[test]
    fn current_unhomed_projection_omits_the_disabled_trailing_spare() {
        use crate::ffi::SlsSpaceType;
        let screens = vec![with_detached_slots(
            core_screen(
                "out-a",
                vec![
                    core_workspace("ws-a1", 1, false, true, false),
                    core_workspace("ws-spare", 2, false, false, true),
                ],
            ),
            &[(900, true)],
        )];
        let desires = vec![
            core_desire("ws-a1", "out-a", Some("space-21"), false, 0),
            core_desire("ws-spare", "out-a", None, true, 1),
        ];
        let types = |sid: u64| match sid {
            900 => Some(SlsSpaceType::Fullscreen),
            21 | 22 => Some(SlsSpaceType::User),
            _ => None,
        };
        let live = detached_row("display-a", &[21, 22], 900);
        let full = [21u64, 900, 22];
        let all = project_core_indicator_with_unhomed(
            &screens,
            &desires,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
            &full,
            &unhomed_stamp(),
            &types,
        )
        .expect("all mode keeps the designated spare");
        assert!(
            all.rows
                .iter()
                .any(|row| row.core.as_ref().is_some_and(|core| core.spare)),
            "All keeps the explicit trailing spare"
        );
        let current = project_core_indicator_with_unhomed(
            &screens,
            &desires,
            1,
            IndicatorMode::Current,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &live,
            &[],
            &full,
            &unhomed_stamp(),
            &types,
        )
        .expect("current mode shows only the current fullscreen slot");
        assert_eq!(
            current.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [900],
            "no disabled N? spare beside the current glyph"
        );
        assert!(current.rows[0].current);
        assert!(current.rows[0].fullscreen.is_some());
    }

    #[test]
    fn unhomed_slots_place_per_output_in_native_order_grouped() {
        use crate::ffi::SlsSpaceType;
        use crate::runtime_types::InputSemanticAction;
        let ns = vec![
            group_display(1, "uuid-a", 0.0),
            group_display(2, "uuid-b", 1440.0),
        ];
        // Read order deliberately disagrees with arrangement order.
        let rows = vec![
            group_row("uuid-b", &[31, 902, 32], 31),
            group_row("uuid-a", &[21, 900, 901, 22], 21),
        ];
        let user_rows = vec![
            Some(desktop_row("uuid-b", &[31, 32], 31)),
            Some(desktop_row("uuid-a", &[21, 22], 21)),
        ];
        let screens = vec![
            with_detached_slots(
                core_screen(
                    "macos-display-1",
                    vec![
                        core_workspace("ws-a1", 1, true, true, false),
                        core_workspace("ws-a2", 2, false, true, false),
                    ],
                ),
                &[(901, false), (900, false)],
            ),
            with_detached_slots(
                core_screen(
                    "macos-display-2",
                    vec![
                        core_workspace("ws-b1", 1, true, true, false),
                        core_workspace("ws-b2", 2, false, true, false),
                    ],
                ),
                &[(902, false)],
            ),
        ];
        let desires = vec![
            core_desire("ws-a1", "macos-display-1", Some("space-21"), false, 0),
            core_desire("ws-a2", "macos-display-1", Some("space-22"), false, 1),
            core_desire("ws-b1", "macos-display-2", Some("space-31"), false, 2),
            core_desire("ws-b2", "macos-display-2", Some("space-32"), false, 3),
        ];
        let types = |sid: u64| match sid {
            900..=902 => Some(SlsSpaceType::Fullscreen),
            21 | 22 | 31 | 32 => Some(SlsSpaceType::User),
            _ => None,
        };
        let all = project_grouped_core_indicator_with_unhomed(
            &screens,
            &desires,
            &ns,
            &rows,
            &user_rows,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
            &unhomed_stamp(),
            &types,
        )
        .expect("grouped native-ordered slots project");
        assert!(all.visible);
        assert_eq!(
            all.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [21, 900, 901, 22, 31, 902, 32]
        );
        for (index, output, surface) in [
            (1usize, "macos-display-1", "fullscreen-900"),
            (2, "macos-display-1", "fullscreen-901"),
            (5, "macos-display-2", "fullscreen-902"),
        ] {
            let row = &all.rows[index];
            let target = row.fullscreen.as_ref().expect("slot identity");
            assert_eq!(target.output, output);
            assert_eq!(target.surface, surface);
            assert!(row.selectable, "an off-current slot stays clickable");
            assert!(!row.current);
        }
        assert!(all.rows[0].current);
        assert!(all.rows[4].current);
        // Numbered grouped rows keep their exact-id route beside the slots.
        let numbered = verify_core_row_click(
            core_click_for(&all.rows[4], 7, 9),
            &all.rows[4],
            7,
            9,
            "gen-9",
            &core_presentation_for(&screens),
            &desires,
            "gen-9",
        )
        .expect("grouped numbered row selects");
        assert_eq!(
            numbered,
            InputSemanticAction::IndicatorSelectWorkspace {
                output: "macos-display-2".to_owned(),
                workspace: "ws-b1".to_owned(),
            }
        );
        // `Current` shows each output's proved current Desktop only.
        let current = project_grouped_core_indicator_with_unhomed(
            &screens,
            &desires,
            &ns,
            &rows,
            &user_rows,
            IndicatorMode::Current,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
            &unhomed_stamp(),
            &types,
        )
        .expect("current mode shows only the proved Desktop rows");
        assert_eq!(
            current.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [21, 31]
        );
        // Display 1 is covered by a detached fullscreen surface whose core
        // slot is current: its glyph appears in `Current` while display 2
        // keeps its own Desktop current.
        let mut detached_screens = screens.clone();
        detached_screens[0].workspaces[0].current = false;
        let detached_rows = vec![
            group_row("uuid-b", &[31, 902, 32], 31),
            group_row("uuid-a", &[21, 900, 901, 22], 900),
        ];
        let detached_users = vec![
            Some(desktop_row("uuid-b", &[31, 32], 31)),
            Some(detached_row("uuid-a", &[21, 22], 900)),
        ];
        detached_screens[0] =
            with_detached_slots(detached_screens[0].clone(), &[(900, true), (901, false)]);
        let current = project_grouped_core_indicator_with_unhomed(
            &detached_screens,
            &desires,
            &ns,
            &detached_rows,
            &detached_users,
            IndicatorMode::Current,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
            &[],
            &unhomed_stamp(),
            &types,
        )
        .expect("the current fullscreen slot is the covered output's current row");
        assert_eq!(
            current.rows.iter().map(|row| row.sid).collect::<Vec<_>>(),
            [900, 31]
        );
        assert!(current.rows[0].current);
        assert!(current.rows[0].fullscreen.is_some());
        assert!(
            current.rows[0].selectable,
            "the current fullscreen slot is enabled like a current Desktop row"
        );
        assert!(current.rows[1].current);
        assert!(current.rows[1].fullscreen.is_none());
    }

    #[test]
    fn fullscreen_slot_click_verifier_refuses_every_stale_or_wrong_fence() {
        use crate::ffi::SlsSpaceType;
        use crate::runtime_types::InputSemanticAction;
        let row = IndicatorRow {
            position: 2,
            ordinal: 0,
            sid: 900,
            current: false,
            detached_current: false,
            occupancy: SpaceOccupancy::Occupied,
            selectable: true,
            representative: None,
            core: None,
            fullscreen: Some(FullscreenSlotTarget {
                output: "out-a".to_owned(),
                surface: "fullscreen-900".to_owned(),
                sid: 900,
                stamp: unhomed_stamp(),
            }),
        };
        let fresh = [21u64, 900, 22];
        let good = fullscreen_click(&row, IndicatorClickKind::Fullscreen, 7, 9);
        let action =
            verify_fullscreen_slot_click(good, &row, 7, 9, &fresh, Some(SlsSpaceType::Fullscreen))
                .expect("the exact live slot selects");
        assert_eq!(
            action,
            InputSemanticAction::IndicatorSelectFullscreenSlot {
                output: "out-a".to_owned(),
                surface: "fullscreen-900".to_owned(),
                rendered_generation: "gen-unhomed".to_owned(),
                rendered_revision: 7,
                rendered_observation_seq: 3,
            }
        );
        // A current slot verifies exactly like any other slot: it submits
        // through the ordinary detached command and the core settles it
        // as redundant with no native work.
        let mut current = row.clone();
        current.current = true;
        assert_eq!(
            verify_fullscreen_slot_click(
                good,
                &current,
                7,
                9,
                &fresh,
                Some(SlsSpaceType::Fullscreen),
            )
            .expect("a current slot verifies for the benign no-op path"),
            action,
        );
        let refusals: Vec<(&str, Result<InputSemanticAction, String>)> = vec![
            (
                "wrong rendered SID",
                verify_fullscreen_slot_click(
                    IndicatorClick {
                        expected_sid: 901,
                        ..good
                    },
                    &row,
                    7,
                    9,
                    &fresh,
                    Some(SlsSpaceType::Fullscreen),
                ),
            ),
            (
                "wrong click kind",
                verify_fullscreen_slot_click(
                    fullscreen_click(&row, IndicatorClickKind::Numbered, 7, 9),
                    &row,
                    7,
                    9,
                    &fresh,
                    Some(SlsSpaceType::Fullscreen),
                ),
            ),
            (
                "wrong position",
                verify_fullscreen_slot_click(
                    IndicatorClick {
                        position: 3,
                        ..good
                    },
                    &row,
                    7,
                    9,
                    &fresh,
                    Some(SlsSpaceType::Fullscreen),
                ),
            ),
            (
                "zero topology revision",
                verify_fullscreen_slot_click(
                    fullscreen_click(&row, IndicatorClickKind::Fullscreen, 7, 0),
                    &row,
                    7,
                    9,
                    &fresh,
                    Some(SlsSpaceType::Fullscreen),
                ),
            ),
            (
                "stale topology revision",
                verify_fullscreen_slot_click(
                    fullscreen_click(&row, IndicatorClickKind::Fullscreen, 7, 8),
                    &row,
                    7,
                    9,
                    &fresh,
                    Some(SlsSpaceType::Fullscreen),
                ),
            ),
            (
                "stale UI generation",
                verify_fullscreen_slot_click(
                    fullscreen_click(&row, IndicatorClickKind::Fullscreen, 8, 9),
                    &row,
                    7,
                    9,
                    &fresh,
                    Some(SlsSpaceType::Fullscreen),
                ),
            ),
            (
                "surface exited",
                verify_fullscreen_slot_click(
                    good,
                    &row,
                    7,
                    9,
                    &[21, 22],
                    Some(SlsSpaceType::Fullscreen),
                ),
            ),
            (
                "surface retyped",
                verify_fullscreen_slot_click(good, &row, 7, 9, &fresh, Some(SlsSpaceType::User)),
            ),
            (
                "surface type unreadable",
                verify_fullscreen_slot_click(good, &row, 7, 9, &fresh, None),
            ),
        ];
        for (name, result) in refusals {
            assert!(result.is_err(), "{name} must refuse");
        }
        let mut disabled = row.clone();
        disabled.selectable = false;
        assert!(
            verify_fullscreen_slot_click(
                good,
                &disabled,
                7,
                9,
                &fresh,
                Some(SlsSpaceType::Fullscreen),
            )
            .is_err()
        );
        let mut empty_identity = row;
        empty_identity.fullscreen = Some(FullscreenSlotTarget {
            output: String::new(),
            surface: String::new(),
            sid: 900,
            stamp: unhomed_stamp(),
        });
        assert!(
            verify_fullscreen_slot_click(
                good,
                &empty_identity,
                7,
                9,
                &fresh,
                Some(SlsSpaceType::Fullscreen),
            )
            .is_err()
        );
    }

    #[test]
    fn fullscreen_slot_label_glyph_and_accessibility_are_contextual() {
        assert_eq!(fullscreen_segment_title(), FULLSCREEN_SLOT_GLYPH);
        assert_eq!(FULLSCREEN_SLOT_GLYPH, "\u{26f6}");
        assert_eq!(FULLSCREEN_SLOT_LABEL, "Fullscreen Space");
        assert_eq!(fullscreen_segment_tooltip(false, true), "Fullscreen Space");
        assert_eq!(
            fullscreen_segment_tooltip(true, false),
            "Fullscreen Space, current",
            "the current surface is a benign no-op, never unavailable copy"
        );
        assert_eq!(
            fullscreen_segment_tooltip(false, false),
            "Fullscreen Space, no armed select route"
        );
        let description = indicator_accessibility_description(&[AccessibleSlot {
            group: 1,
            ordinal: 0,
            occupancy: SpaceOccupancy::Occupied,
            current: true,
            enabled: false,
            fullscreen: true,
        }]);
        assert_eq!(
            description,
            "OmniTiler workspaces. Fullscreen Space, current."
        );
    }
}
