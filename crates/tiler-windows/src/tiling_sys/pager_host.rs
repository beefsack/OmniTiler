#![forbid(unsafe_code)]
use super::*;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::native_guards::WindowKey;
use crate::pager::{
    OutputGeometry, OutputPager, PagerGate, TaskbarFacts, match_bars_to_outputs, pager_suppression,
};
use crate::pager_icons::IconImage;

/// Owner-creation retry when overlay registration fails: fixed 5s, forever,
/// so a failed registration retries promptly without busy-looping pumps.
const PAGER_CREATE_RETRY_SECS: u64 = 5;
/// Icon worker spawn retry: fixed 5s, forever. A fixed delay (no backoff)
/// recovers promptly once threads spawn again while never busy-looping
/// pumps; the pager simply stays icon-less meanwhile.
const PAGER_ICON_RETRY_SECS: u64 = 5;

/// Covering verdict over one native foreground capture: the bool matches the
/// previous fullscreen/game hiding exactly (raw suspend veto plus the
/// managed-overlay exception), while the returned HWND is that same capture
/// for diagnostic attribution (never a second read). `captured` is
/// false only when a test seam short-circuits the suspend read; the HWND is
/// then 0 and carries no identity.
fn pager_covering_detail(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    fulls: &[Rect],
) -> (bool, u64, bool, super::settings::ForegroundRead) {
    let covering = |read: &super::settings::ForegroundRead| {
        crate::pager::pager_covering(
            read.veto.block,
            read.veto.reason == crate::native_guards::ForegroundVetoReason::ManagedOverlay,
        )
    };
    #[cfg(test)]
    if INJECTED_SUSPEND.with(|slot| slot.get()).is_some() {
        let read = suspend_read(state, me, fulls);
        return (covering(&read), 0, false, read);
    }
    let foreground = crate::ffi::foreground_window();
    let read = suspend_read_inner(state, me, fulls, foreground);
    (covering(&read), foreground, true, read)
}

/// Diagnostic-only foreground surface label. Verified desktop-handle and
/// known shell-class matches are reported separately by the caller; XAML
/// shell-island and task-view classes without exe verification are an
/// explicitly heuristic guess. Never an exemption: gates never read this.
fn pager_fg_surface(class: Option<&str>, desktop: bool) -> &'static str {
    if desktop {
        return "desktop-handle";
    }
    match class {
        None => "class-unreadable",
        Some(name) if crate::product_hide::shell_class_excluded(name) => "known-shell-class",
        Some(
            "MultitaskingViewFrame"
            | "TaskSwitcherWnd"
            | "NotifyIconOverflowWindow"
            | "Shell_Flyout"
            | "Windows.UI.Core.CoreWindow"
            | "XamlExplorerHostIslandWindow",
        ) => "possible-shell-surface-heuristic",
        Some(_) => "ordinary",
    }
}

/// Diagnostic-only foreground identity for one capture: the safe window
/// class name (or `"unknown"`) plus the bounded surface label. Uncaptured
/// reads report `skipped`; a captured null foreground reports
/// `no-foreground`. The desktop-handle verdict is measured only on the
/// covering capture by the caller; the elevation side never claims it.
/// Never titles, paths, PIDs, or error strings.
fn pager_fg_identity(captured: bool, hwnd: u64, desktop: bool) -> (String, &'static str) {
    if !captured {
        return ("unknown".to_owned(), "skipped");
    }
    if hwnd == 0 {
        return ("unknown".to_owned(), "no-foreground");
    }
    let class = live_fg_class(hwnd);
    let surface = pager_fg_surface(class.as_deref(), desktop);
    (class.unwrap_or_else(|| "unknown".to_owned()), surface)
}

/// One pump's pager-suppression facts: the gate inputs plus the honest
/// foreground sub-outcomes behind them. The gate bools preserve the existing
/// suppression order exactly; every other field is additive diagnostics.
struct PagerSuppressFacts {
    enabled: bool,
    suspended: bool,
    elevated: bool,
    unknown: bool,
    reason: Option<&'static str>,
    elev_detail: &'static str,
    elev_open: &'static str,
    elev_integrity_read: &'static str,
    elev_integrity: &'static str,
    cover: &'static str,
    cover_desktop: bool,
    cover_visible: bool,
    cover_readable: bool,
    elev_class: String,
    elev_surface: &'static str,
    cover_class: String,
    cover_surface: &'static str,
    /// Handle-value equality of the two sequential foreground captures, not
    /// an atomic same-snapshot guarantee: the covering and elevation reads
    /// run back to back, and the class reads happen later still, so `true`
    /// proves no coherency, lifetime, or security fact. Cover and elevation
    /// attribution stay separate regardless.
    handles_match: bool,
}

/// Suppression facts for one pump: the covering read and the elevation read
/// each capture the foreground once (the existing reads, no new polling).
/// `handles_match` reports only whether the two sequential captures held
/// the same handle value; differing reads never imply a coherent identity,
/// and the elevation side makes no desktop claim from its own read (the
/// measured `cover_desktop` stands alone on the covering capture).
///
/// Gate order is load-bearing for cost as well as precedence: a disabled
/// pager reads neither cover nor elevation, and a suspended (fullscreen)
/// turn skips the elevation probe entirely, including on the entry turn.
/// The disabled/suspended verdicts are reachable here without either read.
fn pager_suppress_facts(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    fulls: &[Rect],
    enabled: bool,
    unknown: bool,
) -> PagerSuppressFacts {
    if !enabled {
        state.pager_elevation.clear();
        return PagerSuppressFacts {
            enabled,
            suspended: false,
            elevated: false,
            unknown,
            reason: pager_suppression(PagerGate {
                enabled,
                suspended: false,
                elevated: false,
                unknown,
            }),
            elev_detail: "skipped-disabled",
            elev_open: "skipped",
            elev_integrity_read: "skipped",
            elev_integrity: "unknown",
            cover: "not-read",
            cover_desktop: false,
            cover_visible: false,
            cover_readable: false,
            elev_class: "unknown".to_owned(),
            elev_surface: "skipped",
            cover_class: "unknown".to_owned(),
            cover_surface: "skipped",
            handles_match: false,
        };
    }
    if state.suspended {
        // Committed suspension (the tick's own covering read proved it): the
        // gate verdict is already known, so the entry turn must hide without
        // any cover or elevation read. This is the transition-turn path for
        // a fullscreen foreground; present stays clear (nothing may show).
        state.pager_elevation.clear();
        return PagerSuppressFacts {
            enabled,
            suspended: true,
            elevated: false,
            unknown,
            reason: pager_suppression(PagerGate {
                enabled,
                suspended: true,
                elevated: false,
                unknown,
            }),
            elev_detail: "skipped-suspended",
            elev_open: "skipped",
            elev_integrity_read: "skipped",
            elev_integrity: "unknown",
            cover: "not-read",
            cover_desktop: false,
            cover_visible: false,
            cover_readable: false,
            elev_class: "unknown".to_owned(),
            elev_surface: "skipped",
            cover_class: "unknown".to_owned(),
            cover_surface: "skipped",
            handles_match: false,
        };
    }
    let (suspended, cover_hw, cover_captured, cover_read) = pager_covering_detail(state, me, fulls);
    if suspended {
        // Fullscreen outranks elevation, so the same turn must not open the
        // foreground process: skip the elevation probe and drop any pinned
        // handle from an earlier foreground.
        state.pager_elevation.clear();
        let (cover_class, cover_surface) =
            pager_fg_identity(cover_captured, cover_hw, cover_read.desktop);
        return PagerSuppressFacts {
            enabled,
            suspended: true,
            elevated: false,
            unknown,
            reason: pager_suppression(PagerGate {
                enabled,
                suspended: true,
                elevated: false,
                unknown,
            }),
            elev_detail: "skipped-suspended",
            elev_open: "skipped",
            elev_integrity_read: "skipped",
            elev_integrity: "unknown",
            cover: cover_read.veto.reason.as_str(),
            cover_desktop: cover_read.desktop,
            cover_visible: cover_read.visible,
            cover_readable: cover_read.dwm_readable,
            elev_class: "unknown".to_owned(),
            elev_surface: "skipped",
            cover_class,
            cover_surface,
            handles_match: false,
        };
    }
    let elev = foreground_pager_elevated_detailed(me, &mut state.pager_elevation);
    let reason = pager_suppression(PagerGate {
        enabled,
        suspended,
        elevated: elev.elevated,
        unknown,
    });
    let handles_match =
        cover_captured && elev.captured && cover_hw != 0 && cover_hw == elev.foreground;
    let (cover_class, cover_surface) =
        pager_fg_identity(cover_captured, cover_hw, cover_read.desktop);
    let (elev_class, elev_surface) = pager_fg_identity(elev.captured, elev.foreground, false);
    PagerSuppressFacts {
        enabled,
        suspended,
        elevated: elev.elevated,
        unknown,
        reason,
        elev_detail: elev.detail,
        elev_open: elev.open,
        elev_integrity_read: elev.integrity_read,
        elev_integrity: elev.integrity,
        cover: cover_read.veto.reason.as_str(),
        cover_desktop: cover_read.desktop,
        cover_visible: cover_read.visible,
        cover_readable: cover_read.dwm_readable,
        elev_class,
        elev_surface,
        cover_class,
        cover_surface,
        handles_match,
    }
}

/// Full change signature over every logged suppress field: identical repeats
/// emit nothing, while any gate-fact, foreground-class, or surface change
/// re-logs even under an unchanged high-level outcome.
fn pager_suppress_signature(facts: &PagerSuppressFacts) -> String {
    format!(
        "{}|en={} sus={} elev={} unk={}|{}|{}|{}|{}|{}|desk={} vis={} read={}|{}|{}|{}|{}|handles={}",
        facts.reason.unwrap_or("show"),
        facts.enabled,
        facts.suspended,
        facts.elevated,
        facts.unknown,
        facts.elev_detail,
        facts.elev_open,
        facts.elev_integrity_read,
        facts.elev_integrity,
        facts.cover,
        facts.cover_desktop,
        facts.cover_visible,
        facts.cover_readable,
        facts.elev_class,
        facts.elev_surface,
        facts.cover_class,
        facts.cover_surface,
        facts.handles_match,
    )
}

/// Max traced outputs, cells per output, and focus marks per cell in one
/// `pager-cells` trace line; the remainder folds into honest omitted
/// counts so a crowded pager never floods the trace.
const MAX_PAGER_CELLS_TRACE_OUTPUTS: usize = 8;
const MAX_PAGER_CELLS_TRACE_CELLS: usize = 8;
const MAX_PAGER_CELLS_TRACE_MINIS: usize = 8;

/// Trace-only cell-payload evidence over the actual frames sent to the
/// renderer: one bounded `pager-cells` value per pump. Logs actual cell
/// fields only (ordinals, workspace tokens, current/focus marks, cell rects,
/// per-miniature rects, raw source rects and window tokens with honest
/// omitted counts); never titles, paths, HWNDs, PIDs, creations, or raw
/// input. Window tokens are the same opaque lifetime ids already carried by
/// `world-apply` desired rows, never native identity. `mini_frames` carries
/// the exact content source rect each miniature was projected from, parallel
/// to `mini_rects`/`mini_windows`, so an exact frame proof survives
/// miniature rounding (a 1px source change re-logs even when the projected
/// miniature is identical). Focus marks ride the cells verbatim (never
/// recomputed here: no second projection). Tick and full reply identity
/// (request, observation, revision) ride the line for correlation only:
/// the change gate never reads them.
/// Eight inputs are the disjoint trace context plus the payload; bundling
/// would hide the call-site borrow split the pump relies on.
#[allow(clippy::too_many_arguments)]
fn pager_cells_trace_value(
    pagers: &[OutputPager],
    output_token: &dyn Fn(&str) -> String,
    workspace_token: &dyn Fn(&str, &str) -> String,
    token_of: &dyn Fn(&crate::native_guards::WindowKey) -> Option<String>,
    tick: u64,
    observation: u64,
    revision: u64,
    request: &str,
) -> serde_json::Value {
    let mut outputs = Vec::new();
    for pager in pagers.iter().take(MAX_PAGER_CELLS_TRACE_OUTPUTS) {
        let mut cells = Vec::new();
        for (index, cell) in pager
            .cells
            .iter()
            .enumerate()
            .take(MAX_PAGER_CELLS_TRACE_CELLS)
        {
            let ws = pager.ids.get(index).map(String::as_str).unwrap_or("");
            let marks: Vec<serde_json::Value> = cell
                .mini_focused
                .iter()
                .take(MAX_PAGER_CELLS_TRACE_MINIS)
                .map(|focused| serde_json::Value::from(*focused))
                .collect();
            let shown = MAX_PAGER_CELLS_TRACE_MINIS.min(cell.mini_focused.len());
            let mini_rects: Vec<serde_json::Value> = cell
                .minis
                .iter()
                .take(MAX_PAGER_CELLS_TRACE_MINIS)
                .map(|rect| {
                    serde_json::json!({
                        "x": rect.x,
                        "y": rect.y,
                        "w": rect.w,
                        "h": rect.h,
                    })
                })
                .collect();
            let mini_frames: Vec<serde_json::Value> = cell
                .mini_sources
                .iter()
                .take(MAX_PAGER_CELLS_TRACE_MINIS)
                .map(|rect| {
                    serde_json::json!({
                        "x": rect.x,
                        "y": rect.y,
                        "w": rect.w,
                        "h": rect.h,
                    })
                })
                .collect();
            let mini_windows: Vec<serde_json::Value> = cell
                .mini_keys
                .iter()
                .take(MAX_PAGER_CELLS_TRACE_MINIS)
                .map(|key| match token_of(key) {
                    Some(token) => serde_json::Value::from(token),
                    None => serde_json::Value::Null,
                })
                .collect();
            cells.push(serde_json::json!({
                "ord": cell.ordinal,
                "ws": workspace_token(&pager.output, ws),
                "cur": cell.active,
                "rect": {"x": cell.rect.x, "y": cell.rect.y, "w": cell.rect.w, "h": cell.rect.h},
                "focused": cell.mini_focused.iter().any(|focused| *focused),
                "minis": marks,
                "minis_total": cell.mini_focused.len(),
                "minis_omitted": cell.mini_focused.len().saturating_sub(shown),
                "mini_rects": mini_rects,
                "mini_frames": mini_frames,
                "mini_windows": mini_windows,
                "focused_total": cell.mini_focused.iter().filter(|focused| **focused).count(),
            }));
        }
        outputs.push(serde_json::json!({
            "output": output_token(&pager.output),
            "dpi": pager.dpi,
            "cells": cells,
            "cells_total": pager.cells.len(),
            "cells_omitted": pager.cells.len().saturating_sub(cells.len()),
            "active": pager.active_index,
        }));
    }
    serde_json::json!({
        "event": "pager-cells",
        "tick": tick,
        "request": request,
        "observation": observation,
        "revision": revision,
        "outputs": outputs,
        "outputs_total": pagers.len(),
        "outputs_omitted": pagers.len().saturating_sub(outputs.len()),
    })
}

/// Full change signature over the logged cell payload: output tokens plus
/// per-cell ordinal/workspace/current/rect/any-focused, per-miniature focus
/// bits, rects, raw source rects and window tokens, every total, and the
/// top-level output counts. Raw source rects ride the signature so a
/// sub-miniature-quantum frame change still re-logs. Tick and full reply
/// identity (request, observation, revision) ride the logged line but never
/// the gate, so a new tick or a re-issued reply with identical cells stays
/// silent - while omitted growth past the cap still re-logs.
fn pager_cells_trace_signature(value: &serde_json::Value) -> String {
    let outputs = value
        .get("outputs")
        .map(|outputs| outputs.to_string())
        .unwrap_or_default();
    let total = value
        .get("outputs_total")
        .map(|total| total.to_string())
        .unwrap_or_default();
    let omitted = value
        .get("outputs_omitted")
        .map(|omitted| omitted.to_string())
        .unwrap_or_default();
    format!("{outputs}|{total}|{omitted}")
}

/// Trace-only change-gated cell-payload emission over the actual frames
/// about to reach the renderer: one `pager-cells` line per payload change
/// (baseline included), identical repeats silent. Never a native effect;
/// the gate and the renderer are untouched.
fn emit_pager_cells(
    state: &mut TileLoop,
    pagers: &[OutputPager],
    log_path: &crate::owner_log::OwnerLog,
    tick: u64,
    observation: u64,
    revision: u64,
    request: &str,
) {
    if !state.trace {
        return;
    }
    let value = pager_cells_trace_value(
        pagers,
        &|device| state.output_token(device),
        &|device, workspace| state.workspace_token(device, workspace),
        &|key| state.member_tokens.get(key).cloned(),
        tick,
        observation,
        revision,
        request,
    );
    let signature = pager_cells_trace_signature(&value);
    if state.pager_cells_last.as_deref() == Some(signature.as_str()) {
        return;
    }
    state.pager_cells_last = Some(signature);
    log_json_at(log_path, value);
    // Paired accepted-world proof (TRACE-ONLY): emit the exact stored
    // snapshot proof with this payload change, never a regenerated row.
    // The enforced key is the full (request, observation, revision) triple
    // of the exact reply the pagers above were built from (carried on the
    // cells line for correlation, outside the change gate): the stored
    // proof must name that same triple, or the pairing suppresses instead
    // of emitting old-world evidence for a newer payload. No product
    // effect, no extra emission when the payload gate stays silent.
    if let Some(proof) = state.world.trace_proof() {
        let bound = proof.get("request").and_then(|v| v.as_str()) == Some(request)
            && proof.get("observation").and_then(|v| v.as_u64()) == Some(observation)
            && proof.get("revision").and_then(|v| v.as_u64()) == Some(revision);
        if bound {
            let mut row = proof.clone();
            row["paired"] = serde_json::json!(true);
            log_json_at(log_path, row);
        }
    }
}

/// Pure content mapping from core pager screens to portable pager content:
/// the single production mapper shared by the pump and the offline seam.
/// Maps opaque lifetimes back to member keys (a mechanical race may lag
/// membership) and lays out; it never sorts, renumbers, or filters
/// content. Focus follows the core same-report focus/view epoch rule: the retained foreground may still name the pre-command window
/// while the views already moved, so only the current workspace may carry
/// the mark - a stale token on a departed workspace marks nothing until
/// native observation catches up.
fn pager_content_for_wire(
    screens: &[tiler_core::world_presentation::PagerScreen],
    wire: Option<&str>,
    foreground: &str,
    key_of: &HashMap<&str, &crate::native_guards::WindowKey>,
) -> Vec<crate::pager::PagerContentWorkspace> {
    let screen = wire.and_then(|wire| screens.iter().find(|screen| screen.output == wire));
    screen
        .map(|screen| {
            screen
                .workspaces
                .iter()
                .map(|workspace| crate::pager::PagerContentWorkspace {
                    id: workspace.id.clone(),
                    ordinal: workspace.ordinal,
                    current: workspace.current,
                    windows: workspace
                        .windows
                        .iter()
                        .filter_map(|window| {
                            key_of.get(window.window.0.as_str()).map(|key| {
                                crate::pager::PagerContentMiniature {
                                    key: (*key).clone(),
                                    rect: window.frame,
                                    focused: workspace.current
                                        && crate::pager::pager_window_focused(
                                            window.window.0.as_str(),
                                            foreground,
                                        ),
                                }
                            })
                        })
                        .collect(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Compatibility suppress-state update with the exact legacy semantics:
/// a suppression stores its reason, recovery clears. Returns true when the
/// caller must log. Operates only on `pager_suppress_last`, which the
/// maintenance scheduler reads; the diagnostic signature lives separately in
/// `pager_gate_last` and is never reset here.
fn note_pager_suppress(last: &mut Option<String>, reason: Option<&str>) -> bool {
    match reason {
        Some(reason) => {
            if last.as_deref() == Some(reason) {
                return false;
            }
            *last = Some(reason.to_owned());
            true
        }
        None => {
            if last.is_none() {
                return false;
            }
            *last = None;
            true
        }
    }
}

/// Normal-level diagnostic transition over the full gate signature,
/// independent of the compatibility `pager-suppress` state: logs one
/// `pager-gate` event per signature change, including the first baseline,
/// recovery, and allowed-to-allowed fact changes. Identical repeats stay
/// silent. The outcome is the suppression reason, or `allowed` for a passing
/// gate (gate pass, not native rendering).
fn emit_pager_gate(
    state: &mut TileLoop,
    facts: &PagerSuppressFacts,
    log_path: &crate::owner_log::OwnerLog,
) {
    let signature = pager_suppress_signature(facts);
    if state.pager_gate_last.as_deref() == Some(signature.as_str()) {
        return;
    }
    state.pager_gate_last = Some(signature);
    let mut line = serde_json::json!({
        "event": "pager-gate",
        "outcome": facts.reason.unwrap_or("allowed"),
    });
    pager_suppress_diag(&mut line, facts);
    log_json_at(log_path, line);
}

/// Additive diagnostic fields for a suppress log line. Bounded vocabulary
/// only: gate bools, honest elevation/cover sub-outcomes, the safe window
/// class names, and bounded surface labels. Never HWNDs, PIDs, paths,
/// titles, or error strings.
fn pager_suppress_diag(line: &mut serde_json::Value, facts: &PagerSuppressFacts) {
    line["enabled"] = serde_json::Value::from(facts.enabled);
    line["suspended"] = serde_json::Value::from(facts.suspended);
    line["elevated"] = serde_json::Value::from(facts.elevated);
    line["unknown"] = serde_json::Value::from(facts.unknown);
    line["elev_detail"] = serde_json::Value::from(facts.elev_detail);
    line["elev_open"] = serde_json::Value::from(facts.elev_open);
    line["elev_integrity_read"] = serde_json::Value::from(facts.elev_integrity_read);
    line["elev_integrity"] = serde_json::Value::from(facts.elev_integrity);
    line["cover"] = serde_json::Value::from(facts.cover);
    line["cover_desktop"] = serde_json::Value::from(facts.cover_desktop);
    line["cover_visible"] = serde_json::Value::from(facts.cover_visible);
    line["cover_readable"] = serde_json::Value::from(facts.cover_readable);
    line["fg_class"] = serde_json::Value::from(facts.elev_class.as_str());
    line["fg_surface"] = serde_json::Value::from(facts.elev_surface);
    line["cover_class"] = serde_json::Value::from(facts.cover_class.as_str());
    line["cover_surface"] = serde_json::Value::from(facts.cover_surface);
    line["fg_handles_match"] = serde_json::Value::from(facts.handles_match);
}

fn drop_pager_clicks(state: &TileLoop) -> usize {
    state
        .pager_clicks
        .lock()
        .map(|mut slot| slot.take().is_some() as usize)
        .unwrap_or(0)
}

fn pager_has_pending(state: &TileLoop) -> bool {
    state
        .pager_clicks
        .lock()
        .map(|slot| slot.is_some())
        .unwrap_or(false)
}

/// Pure secondary-enumeration gate: a stale-anchor flag (validated
/// taskbar-subtree edge, rediscovery broadcast, or monitor-topology change
/// folded into `dirty`) or a changed topology fingerprint revalidates, but
/// never while suspended: enumeration and its filter work defer with the
/// flag retained for resume, so gaming owns no taskbar work. The gate never
/// inspects the cached census, so empty, unproven, and proven-but-churned
/// anchors all converge on genuine Explorer change; healthy idle with no
/// Explorer change never enumerates. No timer: rebuild traffic itself
/// (child create/show/hide/location edges) drives convergence.
fn secondary_revalidate_due(dirty: bool, areas_fp: u64, last_fp: u64, suspended: bool) -> bool {
    (dirty || areas_fp != last_fp) && !suspended
}

/// Taskbar bar classes terminating the subtree walk: a queued Explorer
/// window belongs to taskbar UI only when itself or an ancestor carries one
/// of these. Ordinary File Explorer windows (`CabinetWClass` and kin) never
/// match, however hot their traffic gets.
const TASKBAR_BAR_CLASSES: [&str; 2] = ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

/// Max ancestor hops validated per taskbar event: taskbar descendants nest
/// shallowly (bar, child, sub-child); anything deeper is not taskbar UI.
const TASKBAR_SUBTREE_WALK_CAP: usize = 8;

/// Pure taskbar-subtree check over live reads: true when `hwnd` itself or a
/// bounded ancestor chain carries a taskbar bar class. Fail conservatively
/// to stale (true) only when an unreadable class or destroyed handle
/// prevents proving the window unrelated; a fully readable non-matching
/// chain is unrelated (false). Reads run on the owner drain, never in the
/// hook callback.
pub(super) fn taskbar_subtree_hit(hwnd: u64) -> bool {
    let mut cursor = hwnd;
    for _ in 0..TASKBAR_SUBTREE_WALK_CAP {
        if cursor == 0 {
            return false;
        }
        match live_fg_class(cursor) {
            Some(class) if TASKBAR_BAR_CLASSES.contains(&class.as_str()) => return true,
            Some(_) => {}
            None => return true,
        }
        cursor = live_parent_of(cursor);
    }
    false
}

/// Taskbar-scope hook ranges: the same narrow object bands as the global
/// hooks (create/destroy/show/hide plus explicit location-change), installed
/// pid-scoped to the live Explorer identity. The OS delivers only that
/// process here, so game and app windows never reach the taskbar queue.
pub(super) fn taskbar_hook_ranges() -> [(u32, u32); 2] {
    [
        (
            EVENT_OBJECT_CREATE,
            EVENT_OBJECT_SHOW
                .max(EVENT_OBJECT_DESTROY)
                .max(EVENT_OBJECT_HIDE),
        ),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
    ]
}

/// Install the pid-scoped taskbar hooks for one Explorer identity; empty
/// when there is no identity (Explorer gone) or a band refuses. A partial
/// set never stands: the guards drop it on return (unhook on drop) so the
/// next broadcast retries a coherent full scope instead of silently keeping
/// half the bands.
pub(super) fn install_taskbar_hooks(pid: Option<u32>) -> Vec<crate::ffi::WinEventHook> {
    let Some(pid) = pid else {
        return Vec::new();
    };
    let hooks: Vec<crate::ffi::WinEventHook> = taskbar_hook_ranges()
        .into_iter()
        .filter_map(|(min, max)| crate::ffi::install_taskbar_hook(min, max, pid))
        .collect();
    if hooks.len() < taskbar_hook_ranges().len() {
        Vec::new()
    } else {
        hooks
    }
}

/// Pure taskbar-scope reinstall decision: reinstall when the live Explorer
/// pid differs from the cached scope (startup, restart with a new pid, or
/// Explorer gone) or when the installed set is incomplete (failed or partial
/// install must retry on the next broadcast, never strand half-scoped).
/// Identity and band count only, never geometry.
pub(super) fn taskbar_reinstall_due(
    cached: Option<u32>,
    current: Option<u32>,
    installed: usize,
) -> bool {
    cached != current || installed < taskbar_hook_ranges().len()
}

/// Cached/cheap pulse inputs for one pager sync decision. `suspended` and
/// `suppressed` are the committed loop states; `rev_changed` compares the
/// applied pager presentation revision against the last one actually drawn.
#[derive(Clone, Copy, Debug)]
struct PagerSyncPulses {
    enabled: bool,
    suspended: bool,
    suppressed: bool,
    /// Suppression is a missing-fact state (`unknown-facts` / `stale-facts`)
    /// whose only recovery is a fresh native read; safety verdicts never
    /// set this.
    fact_deficient: bool,
    native_dirty: bool,
    taskbar_dirty: bool,
    topology_due: bool,
    gate_dirty: bool,
    present_dirty: bool,
    rev_changed: bool,
    click_pending: bool,
    icons_pending: bool,
    maintenance_due: bool,
    overlay_retry_due: bool,
    icon_retry_due: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PagerSyncDue {
    native: bool,
    gate: bool,
    present: bool,
}

/// Pure pump-cost decision for the taskbar pager. Native AppBar/enumeration
/// work runs only for a dirty native fact set, never while disabled,
/// suspended, or suppressed. Gate facts (fullscreen cover plus elevation)
/// re-evaluate only on their own dirty edge, never while disabled or
/// suspended; a suppressed pager still honors a gate edge because that edge
/// is how recovery is proven. Presentation runs for changed content,
/// completed work, a due maintenance/retry pulse, or changed native facts;
/// recovery from suppression forces it because the strips are hidden.
fn pager_sync_due(pulses: PagerSyncPulses) -> PagerSyncDue {
    if !pulses.enabled {
        return PagerSyncDue {
            native: false,
            gate: pulses.gate_dirty,
            present: false,
        };
    }
    if pulses.suspended {
        // Suspension outranks every other gate leg: no native reads and no
        // presentation while parked. A gate edge still consumes in
        // committed-suspension mode, which hides the strips from the known
        // verdict without reading cover or elevation (the entry turn).
        return PagerSyncDue {
            native: false,
            gate: pulses.gate_dirty,
            present: false,
        };
    }
    if pulses.suppressed {
        // A missing-fact suppression is recoverable only by refreshing the
        // native facts it lacks; safety verdicts (disabled/suspended/
        // elevated) never reach this branch with `fact_deficient`. Every
        // dirty edge is one bounded recovery attempt, then the flag clears.
        let native = pulses.fact_deficient
            && (pulses.native_dirty
                || pulses.taskbar_dirty
                || pulses.topology_due
                || pulses.gate_dirty);
        return PagerSyncDue {
            native,
            gate: pulses.gate_dirty,
            present: false,
        };
    }
    let native = pulses.native_dirty || pulses.taskbar_dirty || pulses.topology_due;
    let present = pulses.present_dirty
        || pulses.rev_changed
        || pulses.click_pending
        || pulses.icons_pending
        || pulses.maintenance_due
        || pulses.overlay_retry_due
        || pulses.icon_retry_due;
    PagerSyncDue {
        native,
        gate: pulses.gate_dirty,
        present,
    }
}

fn pager_sync_pulses(state: &TileLoop, areas: &[MonitorArea], now: Instant) -> PagerSyncPulses {
    PagerSyncPulses {
        enabled: state.taskbar_pager,
        suspended: state.suspended,
        suppressed: state.pager_suppress_last.is_some(),
        fact_deficient: matches!(
            state.pager_suppress_last.as_deref(),
            Some("unknown-facts" | "stale-facts")
        ),
        native_dirty: state.pager_native_dirty,
        taskbar_dirty: state.pager_taskbar_dirty,
        topology_due: areas_fingerprint(areas) != state.pager_areas_fp,
        gate_dirty: state.pager_gate_dirty,
        present_dirty: state.pager_present_dirty,
        rev_changed: pager_revision_pending(state),
        click_pending: pager_has_pending(state),
        icons_pending: state
            .pager_icon_service
            .as_ref()
            .is_some_and(crate::pager_icons_sys::PagerIconService::has_results),
        maintenance_due: state
            .pager_overlays
            .as_ref()
            .and_then(crate::pager_sys::PagerOverlays::maintenance_due_at)
            .is_some_and(|at| now >= at),
        overlay_retry_due: state.pager_overlays.is_none()
            && state.pager_retry_at.is_some_and(|at| now >= at),
        icon_retry_due: state.pager_icon_service.is_none()
            && state.pager_icon_retry_at.is_some_and(|at| now >= at),
    }
}

/// Cached-revision leg of the pager-sync pulses: the last applied reply's
/// presentation revision against the revision the pager last presented.
/// The one comparison behind the staging predicate, reused by trace
/// attribution so the recorded leg never drifts from the gate.
pub(super) fn pager_revision_pending(state: &TileLoop) -> bool {
    state.world.last_reply().map(|reply| reply.presentation.rev) != state.pager_presented_rev
}

/// Staged-work predicate for the owner wait: pager work armed by a tick or
/// drain after the last intake would otherwise strand behind an idle wait.
/// Mirrors [`pager_sync_due`] exactly so suspended/suppressed/retry-wait
/// states never spin a zero-timeout turn.
pub(super) fn pager_sync_pending(state: &TileLoop, areas: &[MonitorArea], now: Instant) -> bool {
    if state.pager_overlays.is_none() && state.pager_retry_at.is_some_and(|at| now < at) {
        return false;
    }
    let due = pager_sync_due(pager_sync_pulses(state, areas, now));
    due.native || due.gate || due.present
}

// Per-pump taskbar-pager sync for the tile loop: safety gate, fresh primary
// taskbar facts, per-output frames from live plus saved rects, and overlay
// present. `rediscovered` is the once-per-turn native rediscovery broadcast
// consumed by the caller (single consumption point). Returns true when a
// click waits (the pump wakes for it; the tick dispatch drains it once).
// Proof owners never page: the caller skips this entirely on proof paths,
// and teardown drops the overlays.
//
// Cost contract: native pager work (the AppBar primary read and secondary
// enumeration) happens only on the native dirty set, never on the quiet
// pump path and never while disabled/suspended/suppressed. The gate
// (fullscreen cover plus elevation) re-evaluates only on a gate edge, and
// presentation only for changed content, completed work, due maintenance,
// or changed facts. `pager_sync_due` owns that decision; this body consumes
// exactly the pulses it reports.
pub(super) fn sync_taskbar_pager(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    fulls: &[Rect],
    areas: &[MonitorArea],
    log_path: &crate::owner_log::OwnerLog,
    now: Instant,
    rediscovered: bool,
) -> bool {
    // Enable the bounded native trace before the first pager operation of
    // this pump (stale-hide `hide_all` below is already a native effect).
    // Disabled tracing captures nothing and drains as a no-op.
    crate::pager_trace::set_enabled(state.trace);
    if rediscovered {
        // Retain the anchor invalidation across suspension/suppression: the
        // broadcast proves Explorer/taskbar identity changed even when this
        // pump does no native work, and resume/recovery consumes it.
        state.pager_taskbar_dirty = true;
    }
    // A calibration broadcast hides every strip at once (inside the window
    // procedure); revalidate from fresh facts before showing again, so no
    // stale pixels survive display/DPI changes. The hide is a rare native
    // indication, so it forces the refresh that must follow it.
    if crate::pager_sys::take_stale_hide() {
        if let Some(overlays) = state.pager_overlays.as_mut() {
            overlays.hide_all();
        }
        state.pager_suppress_last = Some("stale-facts".to_owned());
        state.pager_native_dirty = true;
        state.pager_gate_dirty = true;
        state.pager_present_dirty = true;
    }
    let was_suppressed = state.pager_suppress_last.is_some();
    let mut due = pager_sync_due(pager_sync_pulses(state, areas, now));
    if !(due.native || due.gate || due.present) {
        return pager_has_pending(state);
    }
    // Native facts, only on a dirty native edge: the primary bar read (bar,
    // tray edge, visibility, auto-hide switch, DPI: five reads, no
    // enumeration) is the sole AppBar access on this pump; the secondary
    // enumeration stays behind its own stale-anchor gate. A fact change that
    // affects the gate (`unknown-facts`) or the frames marks the matching
    // later stages dirty on this same turn, so one pump converges.
    let mut primary_changed = false;
    if due.native {
        let primary = crate::pager_sys::read_primary_taskbar();
        primary_changed = primary != state.pager_primary;
        if primary_changed {
            let outcome = match (&state.pager_primary, &primary) {
                (None, Some(_)) => "appeared",
                (Some(_), None) => "gone",
                _ => "changed",
            };
            state.pager_primary = primary;
            // A primary transition is a fact reset: the next gate pass must
            // re-log its outcome instead of inheriting the old suppression.
            state.pager_suppress_last = None;
            log_json_at(
                log_path,
                serde_json::json!({
                    "event": "pager-taskbar",
                    "outcome": outcome,
                    "proven": state.pager_primary.as_ref().is_some_and(|bar| bar.tray_left.is_some()),
                    "visible": state.pager_primary.as_ref().is_some_and(|bar| bar.visible),
                    "autohide": state.pager_primary.as_ref().is_some_and(|bar| bar.autohide),
                }),
            );
        }
        // Slow secondary enumeration (refusal logging only, never
        // positions): the stale-anchor flag (validated taskbar-subtree edge
        // from the drain, the rediscovery broadcast folded above, or a
        // monitor-topology change) revalidates; the flag is retained across
        // suspension and cleared only on revalidation, so a restart observed
        // on a parked pump is never lost.
        let areas_fp = areas_fingerprint(areas);
        if secondary_revalidate_due(
            state.pager_taskbar_dirty,
            areas_fp,
            state.pager_areas_fp,
            state.suspended,
        ) {
            let secondaries = crate::pager_sys::discover_secondaries();
            let secondaries_changed = secondaries != state.pager_secondaries;
            if secondaries.len() != state.pager_secondaries.len() {
                log_json_at(
                    log_path,
                    serde_json::json!({
                        "event": "pager-taskbar",
                        "outcome": "secondaries",
                        "bars": secondaries.len(),
                    }),
                );
            }
            state.pager_secondaries = secondaries;
            state.pager_areas_fp = areas_fp;
            state.pager_taskbar_dirty = false;
            if secondaries_changed {
                due.present = true;
            }
        }
        state.pager_native_dirty = false;
    }
    if primary_changed {
        due.gate = true;
        due.present = true;
    }
    if due.gate {
        state.pager_gate_dirty = false;
        let gate_unknown = areas.is_empty() || state.pager_primary.is_none();
        let facts = pager_suppress_facts(state, me, fulls, state.taskbar_pager, gate_unknown);
        if let Some(reason) = facts.reason {
            // Suppression drops the staged click: a click rendered under an
            // old gate must never replay on a later safe turn.
            let dropped = drop_pager_clicks(state);
            // Suppression also clears queued icon work and stops future
            // requests: an already-started lookup may finish, but its
            // retired generation prevents accepting the result after
            // suppression.
            if let Some(service) = state.pager_icon_service.as_ref() {
                service.clear();
            }
            if let Some(overlays) = state.pager_overlays.as_mut() {
                overlays.hide_all();
            }
            state.pager_served.clear();
            state.pager_present_dirty = false;
            // Never keep a refused foreground's process pinned across a
            // suppression stretch; recovery reopens once and re-proves.
            state.pager_elevation.clear();
            if note_pager_suppress(&mut state.pager_suppress_last, Some(reason)) {
                let mut line = serde_json::json!({"event": "pager-suppress", "outcome": reason});
                if dropped > 0 {
                    line["dropped"] = serde_json::Value::from(dropped);
                }
                pager_suppress_diag(&mut line, &facts);
                log_json_at(log_path, line);
            }
            emit_pager_gate(state, &facts, log_path);
            // Drain the ordered native batch even while suppressed: an OS
            // hide or a calibration hide during a workspace switch must not
            // wait for the next safe turn. Join is drain-context correlation
            // only.
            if state.trace {
                let (observation, revision, request) = state
                    .world
                    .last_reply()
                    .map(|reply| {
                        (
                            reply.based_on_observation_seq,
                            reply.state_revision,
                            reply.request_id.clone(),
                        )
                    })
                    .unwrap_or_default();
                crate::pager_sys::emit_pager_trace(
                    log_path,
                    true,
                    state.tick,
                    &request,
                    observation,
                    revision,
                    "suppressed",
                );
            }
            return false;
        }
        if note_pager_suppress(&mut state.pager_suppress_last, None) {
            let mut line = serde_json::json!({"event": "pager-suppress", "outcome": "show"});
            pager_suppress_diag(&mut line, &facts);
            log_json_at(log_path, line);
        }
        emit_pager_gate(state, &facts, log_path);
        if was_suppressed {
            // Recovery unhid the strips; the same turn must show them.
            due.present = true;
        }
    }
    if state.pager_suppress_last.is_some() {
        // Still suppressed with no gate edge: presentation pulses cannot
        // show anything, and native work stays deferred to the recovery
        // edge (which re-dirties these facts for one convergent pump).
        state.pager_present_dirty = false;
        return pager_has_pending(state);
    }
    if !due.present {
        return pager_has_pending(state);
    }
    state.pager_present_dirty = false;
    if state.pager_overlays.is_none() {
        if state.pager_retry_at.is_some_and(|at| now < at) {
            // Retry-wait holds no new production triple, but any queued
            // native traffic still drains with the last-reply correlation.
            if state.trace {
                let (observation, revision, request) = state
                    .world
                    .last_reply()
                    .map(|reply| {
                        (
                            reply.based_on_observation_seq,
                            reply.state_revision,
                            reply.request_id.clone(),
                        )
                    })
                    .unwrap_or_default();
                crate::pager_sys::emit_pager_trace(
                    log_path,
                    true,
                    state.tick,
                    &request,
                    observation,
                    revision,
                    "retry-wait",
                );
            }
            return false;
        }
        match crate::pager_sys::PagerOverlays::new(Some(log_path.clone()), &state.pager_clicks) {
            Ok(overlays) => {
                state.pager_overlays = Some(overlays);
                state.pager_retry_at = None;
            }
            Err(error) => {
                state.pager_retry_at = Some(now + Duration::from_secs(PAGER_CREATE_RETRY_SECS));
                log_json_at(
                    log_path,
                    serde_json::json!({"event": "pager-window", "outcome": "owner-failed", "cause": error.to_string()}),
                );
                // Owner failure still drains queued native traffic with the
                // last-reply correlation; no raw error beyond the existing
                // owner-failed cause line.
                if state.trace {
                    let (observation, revision, request) = state
                        .world
                        .last_reply()
                        .map(|reply| {
                            (
                                reply.based_on_observation_seq,
                                reply.state_revision,
                                reply.request_id.clone(),
                            )
                        })
                        .unwrap_or_default();
                    crate::pager_sys::emit_pager_trace(
                        log_path,
                        true,
                        state.tick,
                        &request,
                        observation,
                        revision,
                        "owner-failed",
                    );
                }
                return false;
            }
        }
    }
    let geos: Vec<OutputGeometry> = areas
        .iter()
        .map(|area| OutputGeometry {
            device: area.device.clone(),
            full: area.full,
            work: area.work,
        })
        .collect();
    let bars: Vec<TaskbarFacts> = state
        .pager_primary
        .iter()
        .cloned()
        .chain(state.pager_secondaries.iter().cloned())
        .collect();
    let mut pagers: Vec<OutputPager> = Vec::new();
    // Artwork snapshot for this pump: prune the cache and drain finished
    // worker lookups first, then frame from cache hits. Paint never touches
    // foreign windows or waits. An icon retry is armed only after overlays
    // exist, and production never clears them, so a due icon retry always
    // reaches this drain on an eligible turn.
    let icons = drain_icon_cache(state, now, log_path);
    // Uniform pager content (stage 5): the sole content authority for
    // rings, ordinals, currency, ordered paint lists, and resolved source
    // rectangles rides the last applied reply. The adapter only maps opaque
    // lifetimes back to member keys (a mechanical race may lag membership)
    // and lays out; it never sorts, renumbers, or filters content. No reply
    // yet (startup) renders no workspaces. The snapshot tuple carries the
    // full (request, observation, revision) identity of the exact reply
    // the pagers below are built from; the trace gate and the paired-proof
    // guard below key on that same triple, so a newer snapshot can never
    // pair with an older proof.
    let (screens, foreground, observation, revision, request, drawn_rev): (
        Vec<tiler_core::world_presentation::PagerScreen>,
        String,
        u64,
        u64,
        String,
        Option<u64>,
    ) = state
        .world
        .last_reply()
        .map(|reply| {
            (
                reply.presentation.pager.clone(),
                reply.presentation.foreground.clone(),
                reply.based_on_observation_seq,
                reply.state_revision,
                reply.request_id.clone(),
                // The revision actually drawn for these cells: the exact
                // reply's presentation revision, never the latest cached
                // state revision and never a guess when no reply exists.
                Some(reply.presentation.rev),
            )
        })
        .unwrap_or_default();
    // Shared owner resolve (first consumer to observe a moved version runs
    // the single WinRT resolve; the border already resolved above on turns
    // it painted, so this is usually a cache hit): the strips paint the
    // same snapshot the border used, with no second native call. The
    // focused miniature resolves its independent highlight colour from the
    // loop's pager-highlight style plus that same snapshot (see
    // `crate::pager_highlight::effective_color`), never the ring and never
    // the pager cell fill.
    let accent = super::accent_owner::refresh_shared_accent(state);
    let focused_highlight = crate::pager_highlight::effective_color(&state.pager_highlight, accent);
    let key_of: HashMap<&str, &crate::native_guards::WindowKey> = state
        .member_tokens
        .iter()
        .map(|(key, token)| (token.as_str(), key))
        .collect();
    for (geo_index, bar_index) in match_bars_to_outputs(&geos, &bars) {
        let area = &areas[geo_index];
        let bar: TaskbarFacts = bars[bar_index];
        let wire = state.wire_of(&area.device);
        // Unknown wire or no core screen renders no workspaces (the zero-cell
        // strip refuses exactly like the old empty ring).
        let content: Vec<crate::pager::PagerContentWorkspace> =
            pager_content_for_wire(&screens, wire.as_deref(), &foreground, &key_of);
        match crate::pager::build_output_pager_from_content(
            &content,
            &icons,
            &area.device,
            area.full,
            &bar,
            focused_highlight,
            drawn_rev,
        ) {
            Ok(pager) => {
                state.pager_refusals.remove(&area.device);
                pagers.push(pager);
            }
            Err(refusal) => {
                let reason = refusal.as_str().to_owned();
                if state.pager_refusals.get(&area.device) != Some(&reason) {
                    state
                        .pager_refusals
                        .insert(area.device.clone(), reason.clone());
                    log_json_at(
                        log_path,
                        serde_json::json!({
                            "event": "pager-refused",
                            "output": geo_index,
                            "reason": reason,
                        }),
                    );
                }
            }
        }
    }
    // Outputs with no matched bar refuse loudly once, never guessed.
    for (geo_index, area) in areas.iter().enumerate() {
        let matched = match_bars_to_outputs(&geos, &bars)
            .iter()
            .any(|(geo, _)| *geo == geo_index);
        if !matched && state.pager_refusals.get(&area.device) != Some(&"no-taskbar".to_owned()) {
            state
                .pager_refusals
                .insert(area.device.clone(), "no-taskbar".to_owned());
            log_json_at(
                log_path,
                serde_json::json!({
                    "event": "pager-refused",
                    "output": geo_index,
                    "reason": "no-taskbar",
                }),
            );
        }
    }
    state.pager_served = pagers.iter().map(|pager| pager.output.clone()).collect();
    // Trace-only cell-payload evidence over these exact frames (actual
    // cells sent to the renderer below, never a reply approximation):
    // change-gated, bounded, no native effect.
    if state.trace {
        let tick = state.tick;
        emit_pager_cells(
            state,
            &pagers,
            log_path,
            tick,
            observation,
            revision,
            &request,
        );
    }
    // Queue lookups only for served miniatures that can actually draw an
    // icon: artwork nobody can see is never loaded.
    request_drawable_icons(state, &pagers, now);
    if let Some(overlays) = state.pager_overlays.as_mut() {
        let taskbar_visible = state.pager_primary.as_ref().map(|bar| bar.visible);
        overlays.sync(&pagers, now, state.trace, accent, taskbar_visible);
        // The revision actually handed to the renderer for these cells: a
        // fresh reply with the same content revision stays silent next pump,
        // while any newer presentation revision repaints once.
        state.pager_presented_rev = drawn_rev;
        // Bounded native batch joined to this exact production triple, so an
        // unchanged presentation with live native traffic still reports.
        // The context label names the drain site; joins are correlation
        // for queued OS messages, never causal attribution.
        if state.trace {
            crate::pager_sys::emit_pager_trace(
                log_path,
                true,
                state.tick,
                &request,
                observation,
                revision,
                "safe",
            );
        }
        pager_has_pending(state)
    } else {
        false
    }
}

/// Spawn (or spawn-retry) the single icon worker on the safe path. A failed
/// spawn logs once per retry and retries on a fixed cadence, never busy
/// every pump.
fn ensure_icon_service(state: &mut TileLoop, log_path: &crate::owner_log::OwnerLog, now: Instant) {
    if state.pager_icon_service.is_some() {
        return;
    }
    if state.pager_icon_retry_at.is_some_and(|at| now < at) {
        return;
    }
    match crate::pager_icons_sys::PagerIconService::try_new() {
        Some(service) => {
            state.pager_icon_service = Some(service);
            state.pager_icon_retry_at = None;
        }
        None => {
            state.pager_icon_retry_at = Some(now + Duration::from_secs(PAGER_ICON_RETRY_SECS));
            log_json_at(
                log_path,
                serde_json::json!({
                    "event": "pager-icons",
                    "outcome": "worker-spawn-failed",
                    "retry_secs": PAGER_ICON_RETRY_SECS,
                }),
            );
        }
    }
}

/// Pump the icon cache: prune to live membership, drain finished worker
/// lookups into the cache with one outcome line per active batch,
/// and return current artwork hits for the frame. Never queries or waits
/// on foreign windows.
fn drain_icon_cache(
    state: &mut TileLoop,
    now: Instant,
    log_path: &crate::owner_log::OwnerLog,
) -> HashMap<WindowKey, Arc<IconImage>> {
    let mut keys: Vec<WindowKey> = Vec::new();
    for output in state.output_devices() {
        for id in state.workspace_ids(&output) {
            keys.extend(state.workspace_members(&output, &id));
        }
    }
    let live: HashSet<WindowKey> = keys.iter().cloned().collect();
    state.pager_icon_cache.prune(&live);
    ensure_icon_service(state, log_path, now);
    if let Some(service) = state.pager_icon_service.as_ref() {
        let mut hits = 0u64;
        let mut misses = 0u64;
        let mut window = 0u64;
        let mut class = 0u64;
        let mut exe = 0u64;
        let mut refused = 0u64;
        for result in service.drain() {
            if result.image.is_some() {
                hits += 1;
                match result.source {
                    crate::pager_icons::IconSource::Window => window += 1,
                    crate::pager_icons::IconSource::Class => class += 1,
                    crate::pager_icons::IconSource::Exe => exe += 1,
                    _ => {}
                }
            } else {
                misses += 1;
                if result.source == crate::pager_icons::IconSource::Refused {
                    refused += 1;
                }
            }
            // Late results for departed keys never enter the cache.
            if live.contains(&result.key) {
                state.pager_icon_cache.insert(result.key, result.image, now);
            }
        }
        if hits + misses > 0 {
            log_json_at(
                log_path,
                serde_json::json!({
                    "event": "pager-icons",
                    "outcome": "results",
                    "hits": hits,
                    "misses": misses,
                    "window": window,
                    "class": class,
                    "exe": exe,
                    "refused": refused,
                }),
            );
        }
    }
    let mut artwork = HashMap::new();
    for key in &keys {
        if let Some(image) = state.pager_icon_cache.get(key) {
            artwork.insert(key.clone(), image);
        }
    }
    artwork
}

/// Queue lookups only for served miniatures that fit a legible icon, and
/// prune queued requests that are no longer drawable. The cache still
/// prunes against all live keys; artwork nobody can see is simply never
/// loaded.
fn request_drawable_icons(state: &mut TileLoop, pagers: &[OutputPager], now: Instant) {
    let mut drawable = HashSet::new();
    for pager in pagers {
        for cell in &pager.cells {
            for (mini, key) in cell.minis.iter().zip(cell.mini_keys.iter()) {
                if crate::pager_icons::icon_rect_for_mini(*mini, pager.dpi).is_some() {
                    drawable.insert(key.clone());
                }
            }
        }
    }
    let Some(service) = state.pager_icon_service.as_ref() else {
        return;
    };
    service.prune_pending(&drawable);
    let requests = state
        .pager_icon_cache
        .requests(drawable.iter().cloned(), now);
    service.request(requests);
}

pub(super) fn areas_fingerprint(areas: &[MonitorArea]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut mix = |word: u64| {
        hash ^= word;
        hash = hash.wrapping_mul(0x100000001b3);
    };
    for area in areas {
        for byte in area.device.bytes() {
            mix(u64::from(byte));
        }
        for value in [
            area.full.x,
            area.full.y,
            area.full.w,
            area.full.h,
            area.work.x,
            area.work.y,
            area.work.w,
            area.work.h,
        ] {
            mix(value as u64);
        }
    }
    hash
}

/// Dispatch one output-scoped pager click through the existing select
/// resolver. Called beside the tray-select poll on non-gesture turns
/// (suspended and active alike); every refusal consumes once with an opaque
/// log line and no native effect. The poll re-verifies the exact visibility
/// gate (opt-out, the same fullscreen covering, elevation, unknown facts):
/// a click queued under an old gate never dispatches after suppression, and
/// clicks naming an output with no currently served strip refuse as
/// not-served. Identity and scope belong to the core, which settles
/// `stale-render-target` from the truthful drawn revision; this poll adds no
/// local scope fence and never requires the output to be focused.
pub(super) fn poll_pager_select(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
) {
    let click = state
        .pager_clicks
        .lock()
        .map(|mut slot| slot.take())
        .unwrap_or_default();
    let Some(request) = click else {
        return;
    };
    // The 1-based ordinal is logging-only (u8 log lane): clamp the bound so
    // a corrupt index can never overflow the log field or retarget.
    let index = request.index.min(255) as u8;
    state.tick += 1;
    let tick = state.tick;
    let start = Instant::now();
    // Renderer input requires the revision actually drawn on the clicked
    // cell. A click whose painted frame predates any applied reply (or that
    // was staged without a drawn revision) has no truthful revision to
    // report, so it refuses locally and is consumed once: the core must
    // never receive a guessed or defaulted revision.
    let Some(render_rev) = request.render_rev else {
        let mut line = workspace_log(
            state,
            tick,
            "select",
            index,
            "pager",
            "refused-no-drawn-revision",
        );
        line["output"] = serde_json::Value::from(state.output_token(&request.output));
        log_json_at(&state.log_path, line);
        return;
    };
    let facts = pager_suppress_facts(state, me, fulls, state.taskbar_pager, areas.is_empty());
    if let Some(reason) = facts.reason {
        let mut line = workspace_log(state, tick, "select", index, "pager", reason);
        pager_suppress_diag(&mut line, &facts);
        log_json_at(&state.log_path, line);
        return;
    }
    if !state.pager_served.contains(&request.output) {
        let mut line = workspace_log(state, tick, "select", index, "pager", "refused-not-served");
        line["output"] = serde_json::Value::from(state.output_token(&request.output));
        log_json_at(&state.log_path, line);
        return;
    }
    dispatch_verified_select(
        state,
        me,
        store,
        dir,
        fulls,
        areas,
        &request.output,
        &request.workspace,
        Some(render_rev),
        index,
        tick,
        start,
        "pager",
    );
}

/// Shared select body for the tray menu ("tray") and the taskbar pager
/// ("pager"): fresh observation, departure memory, and the existing
/// `workspace_do_select` resolver with bounded opaque logging. The caller
/// owns the scope fence; this never guesses a target.
#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_verified_select(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    store: &LedgerStore,
    dir: &Path,
    fulls: &[Rect],
    areas: &[MonitorArea],
    output: &str,
    target: &str,
    render_rev: Option<u64>,
    index: u8,
    tick: u64,
    start: Instant,
    edge: &'static str,
) {
    state.ensure_device(output);
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut retained: Vec<RetainedRow> = Vec::new();
    let Some(mut observed) = state.observe(me, fulls, &mut skipped, &mut retained) else {
        log_json_at(
            &state.log_path,
            workspace_log(state, tick, "select", index, edge, "observation-failed"),
        );
        return;
    };
    publish_managed(state, me, &observed, &retained);
    ensure_workspace_assignments(state, me, &mut observed, &retained, areas);
    workspace_close_cleanup(state);
    let ctx = ActionCtx {
        correlation: format!("act-{tick}"),
        tick,
        queued_at: start,
        start,
    };
    // Departure memory is core-owned history now: the select command below
    // records it, so the adapter logs nothing here.
    let effect = workspace_do_select(
        state,
        me,
        store,
        dir,
        fulls,
        areas,
        &mut observed,
        &retained,
        output,
        target,
        render_rev,
        &ctx,
    );
    log_json_at(
        &state.log_path,
        workspace_log(state, tick, "select", index, edge, effect.outcome),
    );
    log_workspace_action(
        state,
        &state.log_path.clone(),
        &ActionLine {
            ctx: &ctx,
            op: "select",
            index,
            edge,
            outcome: effect.outcome,
            focus: effect.focus,
            timings: &ActionTimings {
                transition_ms: effect.transition_ms,
                observation_ms: effect.observation_ms,
                source_plan_ms: 0,
                target_plan_ms: effect.plan_ms,
                source_geometry_ms: 0,
                target_geometry_ms: effect.geometry_ms,
                hide_ms: effect.hide_ms,
                reveal_ms: effect.reveal_ms,
                focus_ms: effect.focus_ms,
            },
            source_workspace: &effect.source_workspace,
            target_workspace: &effect.target_workspace,
            source: None,
            target: effect.geometry.as_ref(),
        },
    );
}

#[cfg(test)]
mod pager_host_tests {
    use super::rmax03_adapter_tests::test_state;
    use super::{
        MonitorArea, ObservedWindow, PagerElevationCache, RetainedRow, clear_pending_seams,
        emit_pager_cells, emit_pager_gate, foreground_elevated, foreground_elevated_detailed,
        foreground_pager_elevated, foreground_pager_elevated_detailed, inject_pending_elev_probe,
        inject_pending_elevated, inject_pending_fg_class, inject_pending_observe,
        inject_pending_suspend, inject_pending_tag, inject_pending_zorder, note_pager_suppress,
        pager_cells_trace_signature, pager_cells_trace_value, pager_fg_surface,
        pager_suppress_diag, pager_suppress_facts, pager_suppress_signature, poll_pager_select,
    };
    use crate::tray_pager::SelectScope;

    fn pager_me() -> crate::model::ProcessIdentity {
        crate::model::ProcessIdentity {
            pid: 5009,
            process_creation: "creation-pager-me".to_owned(),
            user_sid: "S-1-pager".to_owned(),
            session_id: 7,
            exe_path: "C:\\test\\app.exe".to_owned(),
        }
    }

    fn pager_areas(output: &str) -> (Vec<MonitorArea>, Vec<tiler_core::geometry::Rect>) {
        let full = tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        (
            vec![MonitorArea {
                device: output.to_owned(),
                work: full,
                full,
                dpi: 96,
            }],
            vec![full],
        )
    }

    fn pager_rig() -> (
        super::TileLoop,
        crate::model::ProcessIdentity,
        crate::storage::LedgerStore,
        std::path::PathBuf,
        String,
        String,
        String,
    ) {
        clear_pending_seams();
        // Queue hygiene for thread reuse: drain this thread's isolated
        // taskbar/hook queues (each test thread owns its storage, so this
        // never touches another thread's edges).
        let _ = crate::ffi::take_taskbar_events();
        if let Ok(mut pending) = super::observe::hook_queue().lock() {
            pending.clear();
        }
        let mut state = test_state();
        let me = pager_me();
        // Unique ledger dir per rig: pid plus wall time alone collides when
        // parallel tests mint rigs within one clock tick (LockContended).
        // The sequence follows the existing gate-log rig convention below.
        static RIG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = RIG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "tiler-pager-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            seq
        ));
        let store = crate::storage::LedgerStore::open(&tmp).expect("ledger temp dir");
        let output = "mon-pager".to_owned();
        state.ensure_device(&output);
        // Genuine world seeding (never fabricated adapter state): one
        // observation tick through the loop's own owner mints the core
        // ring so the click scopes below resolve logical workspaces.
        // No native effects; the injected observation below stays empty.
        let areas = vec![super::MonitorArea {
            device: output.clone(),
            work: pager_full(),
            full: pager_full(),
            dpi: 96,
        }];
        super::super::world_tick::dispatch_test_observation(
            &mut state,
            &[],
            &[],
            &areas,
            0,
            None,
            0,
        );
        let ids = state.workspace_ids(&output);
        let active = ids.first().cloned().expect("active workspace");
        // v4 collapses an empty non-current trailing workspace, so the
        // empty bootstrap has one live id. These cases only need a distinct
        // click target and assert that gated/refused clicks never dispatch;
        // name the next logical id directly instead of fabricating a live
        // workspace the core would have to keep for no product reason.
        let target = ids
            .iter()
            .find(|id| **id != active)
            .cloned()
            .unwrap_or_else(|| "ws-2".to_owned());
        assert_ne!(active, target, "active plus a distinct target");
        // Hermetic observation insurance: any accidental dispatch below
        // must still touch no native window. Refused clicks never observe.
        inject_pending_observe(Vec::new(), Vec::new(), false);
        (state, me, store, tmp, output, active, target)
    }

    fn push_click(state: &mut super::TileLoop, output: &str, workspace: &str) {
        // Attach the genuinely drawn revision like a native click does, so
        // the gate tests below reach their own fence instead of tripping the
        // no-drawn-revision refusal first.
        let drawn = state.world.last_reply().map(|reply| reply.presentation.rev);
        *state
            .pager_clicks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) =
            Some(SelectScope::new(output, workspace, 1).with_render_rev(drawn));
    }

    fn pending_clicks(state: &super::TileLoop) -> usize {
        state
            .pager_clicks
            .lock()
            .map(|slot| usize::from(slot.is_some()))
            .unwrap_or(usize::MAX)
    }

    fn open_gate() {
        inject_pending_suspend(Some(false));
        inject_pending_elevated(Some(false));
    }

    #[test]
    fn opt_out_drops_queued_clicks_without_dispatch() {
        let (mut state, me, store, dir, output, active, target) = pager_rig();
        let (areas, fulls) = pager_areas(&output);
        state.taskbar_pager = false;
        // The click names a distinct workspace: any dispatch would move the
        // active view, so an unchanged view proves no dispatch.
        push_click(&mut state, &output, &target);
        open_gate();
        poll_pager_select(&mut state, &me, &store, &dir, &fulls, &areas);
        // Consumed once, never dispatched: no replay later.
        assert_eq!(pending_clicks(&state), 0);
        assert_eq!(state.active_view(&output).as_deref(), Some(active.as_str()));
        clear_pending_seams();
    }

    #[test]
    fn suspended_and_elevated_gates_drop_like_visibility() {
        for (suspended, elevated) in [(Some(true), None), (None, Some(true))] {
            let (mut state, me, store, dir, output, active, target) = pager_rig();
            let (areas, fulls) = pager_areas(&output);
            push_click(&mut state, &output, &target);
            inject_pending_suspend(suspended);
            inject_pending_elevated(elevated);
            poll_pager_select(&mut state, &me, &store, &dir, &fulls, &areas);
            assert_eq!(pending_clicks(&state), 0);
            assert_eq!(state.active_view(&output).as_deref(), Some(active.as_str()));
            clear_pending_seams();
        }
    }

    #[test]
    fn unknown_areas_drop_without_dispatch() {
        let (mut state, me, store, dir, output, active, target) = pager_rig();
        let (_, fulls) = pager_areas(&output);
        push_click(&mut state, &output, &target);
        open_gate();
        poll_pager_select(&mut state, &me, &store, &dir, &fulls, &[]);
        assert_eq!(pending_clicks(&state), 0);
        assert_eq!(state.active_view(&output).as_deref(), Some(active.as_str()));
        clear_pending_seams();
    }

    #[test]
    fn unserved_output_refuses_without_dispatch() {
        let (mut state, me, store, dir, output, active, target) = pager_rig();
        let (areas, fulls) = pager_areas(&output);
        // Gate open and scope live, but no strip is currently served for the
        // output (removed/hidden since the click rendered).
        assert!(state.pager_served.is_empty());
        push_click(&mut state, &output, &target);
        open_gate();
        poll_pager_select(&mut state, &me, &store, &dir, &fulls, &areas);
        assert_eq!(pending_clicks(&state), 0);
        assert_eq!(state.active_view(&output).as_deref(), Some(active.as_str()));
        clear_pending_seams();
    }

    #[test]
    fn latest_click_overwrites_stale_click() {
        let (mut state, _, _, _, output, _, target) = pager_rig();
        // Stage two clicks without draining: only the newest survives, so a
        // stale cell never replays after a newer one.
        push_click(&mut state, &output, "ws-stale");
        push_click(&mut state, &output, &target);
        assert_eq!(pending_clicks(&state), 1);
        let drawn = state.world.last_reply().map(|reply| reply.presentation.rev);
        let staged = state
            .pager_clicks
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default();
        assert_eq!(
            staged,
            Some(SelectScope::new(&output, &target, 1).with_render_rev(drawn)),
            "only the latest click survives"
        );
        clear_pending_seams();
    }

    #[test]
    fn click_without_drawn_revision_refuses_locally() {
        let (mut state, me, store, dir, output, active, target) = pager_rig();
        let (areas, fulls) = pager_areas(&output);
        // Every other gate is open and a strip is served: only the missing
        // drawn revision can explain the refusal.
        state.pager_served.push(output.clone());
        *state
            .pager_clicks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) =
            Some(SelectScope::new(&output, &target, 1));
        open_gate();
        poll_pager_select(&mut state, &me, &store, &dir, &fulls, &areas);
        // Consumed once with no dispatch: a guessed/defaulted revision is
        // never sent to the core.
        assert_eq!(pending_clicks(&state), 0);
        assert_eq!(state.active_view(&output).as_deref(), Some(active.as_str()));
        clear_pending_seams();
    }

    #[test]
    fn window_edge_wakes_accepts_window_shapes_only() {
        use super::observe::window_edge_wakes;
        use super::{
            EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE,
            EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW, EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART,
        };
        // Window-object shapes wake, whether top-level or child: the rule
        // reads the event plus the object id only, never the HWND, so a
        // taskbar descendant (own HWND, OBJID_WINDOW) wakes exactly like
        // its bar. Producer-shaped child traffic is therefore a wake.
        for event in [
            EVENT_OBJECT_CREATE,
            EVENT_OBJECT_DESTROY,
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_HIDE,
            EVENT_OBJECT_LOCATIONCHANGE,
            EVENT_SYSTEM_FOREGROUND,
        ] {
            assert!(
                window_edge_wakes(event, 0),
                "window shape wakes: {event:#X}"
            );
        }
        // Sub-object noise never wakes: client area, title bar, menu and
        // system menu ids carry no window-identity change. Foreground with
        // a non-window id is noise too.
        for id in [-4, -3, -2, -1] {
            for event in [
                EVENT_OBJECT_CREATE,
                EVENT_OBJECT_SHOW,
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_SYSTEM_FOREGROUND,
            ] {
                assert!(
                    !window_edge_wakes(event, id),
                    "sub-object never wakes: {event:#X}/{id}"
                );
            }
        }
        // Move/size transitions and unknown events route elsewhere, never
        // through the wake rule.
        assert!(!window_edge_wakes(EVENT_SYSTEM_MOVESIZESTART, 0));
        assert!(!window_edge_wakes(EVENT_SYSTEM_MOVESIZEEND, 0));
        assert!(!window_edge_wakes(0x800A, 0));
        clear_pending_seams();
    }

    #[test]
    fn secondary_revalidate_due_covers_dirty_topology_and_suspend() {
        // The gate never inspects the cached census: a stale-anchor flag
        // (validated taskbar-subtree edge, broadcast, or topology mark) or a
        // changed fingerprint revalidates, so empty, unproven, and
        // proven-but-churned anchors all converge. Clean plus stable never
        // enumerates. While suspended nothing enumerates: the flag is
        // retained for resume, so gaming owns no taskbar work.
        assert!(super::secondary_revalidate_due(true, 7, 7, false));
        assert!(super::secondary_revalidate_due(false, 7, 8, false));
        assert!(!super::secondary_revalidate_due(false, 7, 7, false));
        assert!(!super::secondary_revalidate_due(true, 7, 7, true));
        assert!(!super::secondary_revalidate_due(false, 7, 8, true));
        assert!(!super::secondary_revalidate_due(false, 7, 7, true));
        clear_pending_seams();
    }

    #[test]
    fn taskbar_reinstall_due_tracks_identity_and_completeness() {
        // Startup or a vanished Explorer with no installed bands re-runs the
        // (native-free, for `None`) install path on the next trigger rather
        // than stranding half-scoped; a stable pid with both bands never
        // reinstalls. Identity and band count only, never geometry: the live
        // unit proves delivery, this locks the decision.
        assert!(super::taskbar_reinstall_due(None, Some(4242), 0));
        assert!(super::taskbar_reinstall_due(None, None, 0));
        assert!(!super::taskbar_reinstall_due(
            Some(4242),
            Some(4242),
            super::taskbar_hook_ranges().len()
        ));
        assert!(super::taskbar_reinstall_due(Some(4242), Some(7777), 2));
        assert!(super::taskbar_reinstall_due(Some(4242), None, 0));
        assert!(super::taskbar_reinstall_due(Some(4242), Some(4242), 0));
        assert!(super::taskbar_reinstall_due(Some(4242), Some(4242), 1));
        clear_pending_seams();
    }

    #[test]
    fn durable_tray_broadcast_refreshes_scope_without_pager_windows() {
        // Restart with zero pager carriers: no overlay exists to receive
        // the broadcast, so the durable tray owner forwards it through the
        // shared flag. The host consumes it exactly once and the reinstall
        // predicate retries a coherent full scope on that turn.
        let _ = crate::ffi::take_pager_rediscover();
        crate::ffi::note_pager_taskbar_rediscover();
        assert!(
            crate::pager_sys::take_rediscover(),
            "forwarded broadcast must flag once"
        );
        assert!(
            !crate::pager_sys::take_rediscover(),
            "flag never replays a second pump"
        );
        assert!(super::taskbar_reinstall_due(None, Some(4242), 0));
        assert!(!super::taskbar_reinstall_due(
            Some(4242),
            Some(4242),
            super::taskbar_hook_ranges().len()
        ));
        clear_pending_seams();
    }

    #[test]
    fn install_taskbar_hooks_needs_identity() {
        // No Explorer identity installs no hooks without touching native
        // scope state; ranges mirror the narrow global object bands.
        // (Refused identities cannot be simulated portably offline; the
        // all-or-nothing shape is covered by `taskbar_reinstall_due` and the
        // unavailable log path in the loop.)
        assert!(super::install_taskbar_hooks(None).is_empty());
        assert_eq!(super::taskbar_hook_ranges().len(), 2);
        clear_pending_seams();
    }

    #[test]
    fn drain_taskbar_edge_marks_dirty_regardless_of_cache() {
        use super::drain_hook_edges;
        use super::observe::hook_queue;
        use super::{EVENT_OBJECT_CREATE, EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW};
        // Empty census (pre-rebuild): producer-shaped Explorer child edges
        // still mark anchors stale. Child HWNDs are fabricated ids, never
        // dereferenced; the object id carries the window shape.
        let (mut state, me, _, _, _, _, _) = pager_rig();
        assert!(state.pager_secondaries.is_empty());
        crate::ffi::hooks::drive_taskbar_event(EVENT_OBJECT_CREATE, 901, 0, 11, 1);
        crate::ffi::hooks::drive_taskbar_event(EVENT_OBJECT_SHOW, 902, 0, 11, 2);
        crate::ffi::hooks::drive_taskbar_event(EVENT_OBJECT_LOCATIONCHANGE, 903, 0, 11, 3);
        let log = state.log_path.clone();
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert!(drain.woke);
        assert!(state.pager_taskbar_dirty);
        // Unrelated main-queue traffic never marks anchors stale: game and
        // app wakes flow through the global queue only, so they can never
        // arm secondary enumeration however hot they get.
        let (mut quiet, me, _, _, _, _, _) = pager_rig();
        hook_queue()
            .lock()
            .map(|mut queue| {
                queue.push(super::observe::HookEvent::Wake(
                    super::observe::WakeEdge::test(701, super::observe::HookCause::Foreground),
                ));
                queue.push(super::observe::HookEvent::Wake(
                    super::observe::WakeEdge::test(702, super::observe::HookCause::Visibility),
                ));
            })
            .expect("hook queue");
        let log = quiet.log_path.clone();
        drain_hook_edges(&mut quiet, &me, &log);
        assert!(!quiet.pager_taskbar_dirty);
        clear_pending_seams();
    }

    #[test]
    fn drain_taskbar_sub_object_noise_never_marks_dirty() {
        use super::drain_hook_edges;
        use super::{EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_SHOW};
        // Sub-object Explorer traffic (client/menu ids on real shapes)
        // reaches the scoped queue but the shared window-edge rule drops
        // it: no stale mark, no wake, no enumeration.
        let (mut state, me, _, _, _, _, _) = pager_rig();
        crate::ffi::hooks::drive_taskbar_event(EVENT_OBJECT_SHOW, 911, -4, 11, 1);
        crate::ffi::hooks::drive_taskbar_event(EVENT_OBJECT_LOCATIONCHANGE, 912, -3, 11, 2);
        let log = state.log_path.clone();
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert!(!drain.woke);
        assert!(!state.pager_taskbar_dirty);
        clear_pending_seams();
    }

    #[test]
    fn taskbar_subtree_hit_accepts_bars_and_children() {
        use super::{inject_pending_fg_class, inject_pending_parents, taskbar_subtree_hit};
        // Bar itself matches with no walk; a tray child matches through its
        // bar parent; an unreadable mid-chain link fails conservatively to
        // stale (a destroyed handle cannot prove the window unrelated).
        inject_pending_fg_class(900, Some("Shell_SecondaryTrayWnd".to_owned()));
        inject_pending_fg_class(901, Some("TrayNotifyWnd".to_owned()));
        inject_pending_fg_class(903, Some("TrayNotifyWnd".to_owned()));
        inject_pending_parents(vec![(900, 0), (901, 900), (903, 904), (904, 0)]);
        assert!(taskbar_subtree_hit(900));
        assert!(taskbar_subtree_hit(901));
        assert!(taskbar_subtree_hit(903));
        clear_pending_seams();
    }

    #[test]
    fn taskbar_subtree_hit_rejects_ordinary_explorer_windows() {
        use super::{inject_pending_fg_class, inject_pending_parents, taskbar_subtree_hit};
        // Ordinary File Explorer traffic (top-level or nested, fully
        // readable, no bar class anywhere) never invalidates anchors,
        // however hot it gets. Null handles never match either.
        inject_pending_fg_class(910, Some("CabinetWClass".to_owned()));
        inject_pending_fg_class(911, Some("DirectUIHWND".to_owned()));
        inject_pending_parents(vec![(910, 0), (911, 910)]);
        assert!(!taskbar_subtree_hit(910));
        assert!(!taskbar_subtree_hit(911));
        assert!(!taskbar_subtree_hit(0));
        clear_pending_seams();
    }

    #[test]
    fn drain_taskbar_unrelated_explorer_event_ignored() {
        use super::drain_hook_edges;
        use super::{EVENT_OBJECT_CREATE, inject_pending_fg_class, inject_pending_parents};
        // A fully readable ordinary File Explorer create reaches the scoped
        // queue (same Explorer pid) but validates unrelated: no stale mark,
        // no wake, no enumeration.
        let (mut state, me, _, _, _, _, _) = pager_rig();
        inject_pending_fg_class(920, Some("CabinetWClass".to_owned()));
        inject_pending_parents(vec![(920, 0)]);
        crate::ffi::hooks::drive_taskbar_event(EVENT_OBJECT_CREATE, 920, 0, 11, 1);
        let log = state.log_path.clone();
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert!(!drain.woke);
        assert!(!state.pager_taskbar_dirty);
        clear_pending_seams();
    }

    #[test]
    fn drain_taskbar_child_accepted_and_game_suspend_deferred() {
        use super::drain_hook_edges;
        use super::{EVENT_OBJECT_SHOW, inject_pending_fg_class, inject_pending_parents};
        // A validated taskbar child marks stale and wakes the turn.
        let (mut state, me, _, _, _, _, _) = pager_rig();
        inject_pending_fg_class(930, Some("TrayNotifyWnd".to_owned()));
        inject_pending_fg_class(931, Some("Shell_TrayWnd".to_owned()));
        inject_pending_parents(vec![(930, 931), (931, 0)]);
        crate::ffi::hooks::drive_taskbar_event(EVENT_OBJECT_SHOW, 930, 0, 11, 1);
        let log = state.log_path.clone();
        let drain = drain_hook_edges(&mut state, &me, &log);
        assert!(drain.woke);
        assert!(state.pager_taskbar_dirty);
        // While suspended no filter work runs: the batch only retains the
        // flag for resume (no validation, no wake from the scoped edge).
        let (mut held, me, _, _, _, _, _) = pager_rig();
        held.suspended = true;
        inject_pending_fg_class(940, Some("CabinetWClass".to_owned()));
        inject_pending_parents(vec![(940, 0)]);
        crate::ffi::hooks::drive_taskbar_event(EVENT_OBJECT_SHOW, 940, 0, 11, 2);
        let log = held.log_path.clone();
        let drain = drain_hook_edges(&mut held, &me, &log);
        assert!(!drain.woke);
        assert!(held.pager_taskbar_dirty);
        clear_pending_seams();
    }

    #[test]
    fn hook_queue_storage_stays_isolated_across_threads() {
        // Intended test contract: each test thread owns its hook queue
        // storage, so a parallel drain test can neither steal this test's
        // wakes nor pollute a negative assertion with foreign ones.
        // Barrier-staged producers with distinct HWNDs make cross-thread
        // leakage deterministic on shared storage.
        use super::observe::{HookEvent, hook_queue};
        use std::sync::{Arc, Barrier};
        const THREADS: usize = 8;
        if let Ok(mut pending) = hook_queue().lock() {
            pending.clear();
        }
        let barrier = Arc::new(Barrier::new(THREADS));
        let handles: Vec<_> = (0..THREADS)
            .map(|t| {
                let barrier = barrier.clone();
                std::thread::spawn(move || -> Result<(), String> {
                    let base = 60_000 + (t as isize) * 1_000;
                    hook_queue()
                        .lock()
                        .map(|mut queue| {
                            queue.push(HookEvent::Wake(
                                super::observe::WakeEdge::test(
                                    base,
                                    super::observe::HookCause::Other,
                                ),
                            ));
                            queue.push(HookEvent::Wake(
                                super::observe::WakeEdge::test(
                                    base + 1,
                                    super::observe::HookCause::Visibility,
                                ),
                            ));
                        })
                        .map_err(|_| "queue lock".to_owned())?;
                    barrier.wait();
                    let batch = hook_queue()
                        .lock()
                        .map(|mut queue| std::mem::take(&mut *queue))
                        .map_err(|_| "queue lock".to_owned())?;
                    if batch.len() != 2 {
                        return Err(format!("took {} of 2 staged edges", batch.len()));
                    }
                    for event in &batch {
                        if !matches!(event, HookEvent::Wake(edge) if edge.hwnd == base || edge.hwnd == base + 1)
                        {
                            return Err(format!("foreign edge {event:?}"));
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        for (t, handle) in handles.into_iter().enumerate() {
            let outcome = handle.join().expect("worker thread must join");
            assert!(outcome.is_ok(), "worker {t}: {}", outcome.unwrap_err());
        }
        if let Ok(mut pending) = hook_queue().lock() {
            pending.clear();
        }
    }

    #[test]
    fn icon_spawn_retry_holds_fixed_delay() {
        clear_pending_seams();
        let mut state = test_state();
        let log = crate::owner_log::OwnerLog::disabled();
        let now = std::time::Instant::now();
        // Future gate: no spawn attempt, service stays absent.
        state.pager_icon_retry_at = Some(now + std::time::Duration::from_secs(3600));
        super::ensure_icon_service(&mut state, &log, now);
        assert!(state.pager_icon_service.is_none());
        // Due gate: spawns the worker thread only (no window operations);
        // the gate clears on success.
        state.pager_icon_retry_at = Some(now - std::time::Duration::from_secs(1));
        super::ensure_icon_service(&mut state, &log, now);
        assert!(state.pager_icon_service.is_some());
        assert!(state.pager_icon_retry_at.is_none());
        clear_pending_seams();
    }

    #[test]
    fn observe_records_live_frames_for_managed_members_only() {
        use tiler_core::geometry::Rect;
        clear_pending_seams();
        let mut state = test_state();
        let output = "mon-live".to_owned();
        state.ensure_device(&output);
        let member = crate::native_guards::WindowKey {
            hwnd: 701,
            pid: 7,
            creation: "creation-live".to_owned(),
        };
        state
            .member_tokens
            .insert(member.clone(), "tok-live".to_owned());
        let live_frame = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        };
        let overlay_frame = Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let overlay_key = crate::native_guards::WindowKey {
            hwnd: 702,
            pid: 8,
            creation: "creation-overlay".to_owned(),
        };
        state
            .member_tokens
            .insert(overlay_key.clone(), "tok-overlay".to_owned());
        let mk_observed = |hwnd: u64, token: &str, pid: u32, creation: &str| ObservedWindow {
            hwnd,
            token: token.to_owned(),
            outer: live_frame,
            visible: live_frame,
            insets: crate::tiling::FrameInsets {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            identity: crate::tiling::ObservedTarget {
                hwnd,
                pid,
                process_creation: creation.to_owned(),
                exe_path: "C:\\test\\app.exe".to_owned(),
                user_sid: "S-1-5-test".to_owned(),
                session_id: 1,
            },
            facts: crate::tiling::WindowFacts {
                visible: true,
                minimized: false,
                maximized: false,
                cloaked: false,
                elevated: false,
                shell_kind: crate::tiling::ShellKind::Clear,
                tool_window: false,
                owned: false,
                captionless_fullscreen: false,
                no_activate: false,
                topmost: false,
                dialog: false,
            },
            member_tag: None,
        };
        // A foreign window observes fine but is never a member: excluded
        // (it never rides a report, so the reply content omits it).
        // Genuine world seeding for the member roster below: dispatch the
        // member rows through the loop's own owner so the pager snapshot
        // gates on real engine homing (the foreign window stays unbound).
        let seed_areas = vec![super::MonitorArea {
            device: output.clone(),
            work: live_frame,
            full: live_frame,
            dpi: 96,
        }];
        super::super::world_tick::dispatch_test_observation(
            &mut state,
            &[mk_observed(701, "tok-live", 7, "creation-live")],
            &[overlay_retained_row(
                overlay_key.clone(),
                "tok-overlay",
                overlay_frame,
            )],
            &seed_areas,
            0,
            None,
            0,
        )
        .expect("seed converges");
        // Visible member and retained overlay frames resolve through the
        // retained last-live frame in the reply content; the foreign window
        // never enters pager content.
        let reply = state.world.last_reply().expect("applied reply");
        let painted: Vec<(&str, tiler_core::geometry::Rect)> = reply
            .presentation
            .pager
            .iter()
            .flat_map(|screen| screen.workspaces.iter())
            .flat_map(|workspace| workspace.windows.iter())
            .map(|window| (window.window.0.as_str(), window.frame))
            .collect();
        assert!(
            painted.contains(&("tok-live", live_frame)),
            "live member paints: {painted:?}"
        );
        assert!(
            painted.contains(&("tok-overlay", overlay_frame)),
            "retained overlay paints: {painted:?}"
        );
        assert!(
            painted.iter().all(|(token, _)| *token != "tok-foreign"),
            "foreign window never enters pager content: {painted:?}"
        );
        clear_pending_seams();
    }

    fn live_observed_hwnd(
        hwnd: u64,
        pid: u32,
        creation: &str,
        frame: tiler_core::geometry::Rect,
    ) -> ObservedWindow {
        ObservedWindow {
            hwnd,
            token: format!("tok-{creation}"),
            outer: frame,
            visible: frame,
            insets: crate::tiling::FrameInsets {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            identity: crate::tiling::ObservedTarget {
                hwnd,
                pid,
                process_creation: creation.to_owned(),
                exe_path: "C:\\test\\app.exe".to_owned(),
                user_sid: "S-1-5-test".to_owned(),
                session_id: 1,
            },
            facts: crate::tiling::WindowFacts {
                visible: true,
                minimized: false,
                maximized: false,
                cloaked: false,
                elevated: false,
                shell_kind: crate::tiling::ShellKind::Clear,
                tool_window: false,
                owned: false,
                captionless_fullscreen: false,
                no_activate: false,
                topmost: false,
                dialog: false,
            },
            member_tag: None,
        }
    }

    /// Retained overlay row with rideable native facts (mirrors the
    /// production observe path: kept maximized/fullscreen overlays carry
    /// their fresh native facts, so the report fact stays readable and the
    /// reply content resolves the retained frame).
    fn overlay_retained_row(
        key: crate::native_guards::WindowKey,
        token: &str,
        frame: tiler_core::geometry::Rect,
    ) -> RetainedRow {
        RetainedRow {
            key,
            token: token.to_owned(),
            rect: Some(frame),
            maximized: false,
            fullscreen: true,
            facts: Some(crate::tiling::WindowFacts {
                visible: true,
                minimized: false,
                maximized: false,
                cloaked: false,
                elevated: false,
                shell_kind: crate::tiling::ShellKind::Clear,
                tool_window: false,
                owned: false,
                captionless_fullscreen: true,
                no_activate: false,
                topmost: false,
                dialog: false,
            }),
        }
    }

    fn pager_bar() -> crate::pager::TaskbarFacts {
        crate::pager::TaskbarFacts {
            rect: tiler_core::geometry::Rect {
                x: 0,
                y: 1040,
                w: 1920,
                h: 40,
            },
            tray_left: Some(1700),
            kind: crate::pager::TaskbarKind::Primary,
            visible: true,
            autohide: false,
            dpi: crate::pager::PAGER_BASE_DPI,
        }
    }

    fn pager_full() -> tiler_core::geometry::Rect {
        tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        }
    }

    fn pager_frame_for(state: &super::TileLoop, output: &str) -> crate::pager::OutputPager {
        // Uniform reply content (stage 5) through the shared production
        // mapper: the adapter only maps opaque lifetimes back to member
        // keys and lays out, never sorts or filters.
        let foreground: String = state
            .world
            .last_reply()
            .map(|reply| reply.presentation.foreground.clone())
            .unwrap_or_default();
        focus_pager_for(state, output, &foreground)
    }

    /// Test-only foreground override over the shared production mapper:
    /// genuine core screens from the last reply plus the tick-time token
    /// production would carry same-report (offline the reply foreground is
    /// always empty because presentation ingress needs a live read). The
    /// mapping itself is never reimplemented here.
    fn focus_pager_for(
        state: &super::TileLoop,
        output: &str,
        foreground: &str,
    ) -> crate::pager::OutputPager {
        use std::collections::HashMap;
        let screens = state
            .world
            .last_reply()
            .map(|reply| reply.presentation.pager.clone())
            .unwrap_or_default();
        let wire = state.wire_of(output).expect("device mapped");
        let key_of: HashMap<&str, &crate::native_guards::WindowKey> = state
            .member_tokens
            .iter()
            .map(|(key, token)| (token.as_str(), key))
            .collect();
        let content = super::pager_content_for_wire(&screens, Some(&wire), foreground, &key_of);
        assert!(!content.is_empty(), "core screen");
        crate::pager::build_output_pager_from_content(
            &content,
            &HashMap::new(),
            output,
            pager_full(),
            &pager_bar(),
            // Same resolution as production (highlight style plus the
            // shared snapshot, no new query): the test seam holds no live
            // broadcast, so this reads the retained cache verbatim.
            crate::pager_highlight::effective_color(
                &state.pager_highlight,
                state.accent_shared.get(),
            ),
            state.world.last_reply().map(|reply| reply.presentation.rev),
        )
        .expect("pager anchors on the bottom-docked bar")
    }

    #[test]
    fn pager_retains_native_order_with_overlay_topmost() {
        use tiler_core::geometry::Rect;
        clear_pending_seams();
        let mut state = test_state();
        let output = "mon-z".to_owned();
        state.ensure_device(&output);
        // HWND order is the inverse of the native stacking: the topmost
        // (kept fullscreen overlay) carries the smallest HWND.
        let mk = |hwnd: u64, creation: &str| crate::native_guards::WindowKey {
            hwnd,
            pid: 7,
            creation: creation.to_owned(),
        };
        let plain = mk(801, "creation-plain");
        let tiled = mk(802, "creation-tiled");
        let overlay = mk(800, "creation-overlay");
        let plain_frame = Rect {
            x: 0,
            y: 0,
            w: 960,
            h: 540,
        };
        let tiled_frame = Rect {
            x: 960,
            y: 0,
            w: 960,
            h: 540,
        };
        let overlay_frame = pager_full();
        for (key, token) in [
            (&plain, "tok-creation-plain"),
            (&tiled, "tok-creation-tiled"),
            (&overlay, "tok-creation-overlay"),
        ] {
            state.member_tokens.insert(key.clone(), token.to_owned());
        }
        // Stale tile slot for the overlay: capture forwards the report fact
        // from this slot (model grounding) while the fresh native frame
        // rides the live source. The reply must paint the fresh frame.
        let stale_slot = Rect {
            x: 100,
            y: 100,
            w: 200,
            h: 200,
        };
        state
            .member_rects
            .insert("tok-creation-overlay".to_owned(), stale_slot);
        // Genuine world seeding: the pager snapshot gates on real engine
        // homing, so observe first (stashing the scripted native order)
        // then dispatch the member rows through the loop's own owner.
        let seed_areas = vec![super::MonitorArea {
            device: output.clone(),
            work: pager_full(),
            full: pager_full(),
            dpi: 96,
        }];
        inject_pending_observe(
            vec![
                live_observed_hwnd(801, 7, "creation-plain", plain_frame),
                live_observed_hwnd(802, 7, "creation-tiled", tiled_frame),
            ],
            vec![overlay_retained_row(
                overlay.clone(),
                "tok-creation-overlay",
                overlay_frame,
            )],
            false,
        );
        // Scripted native order, top-to-bottom: the retained overlay covers
        // both ordinary windows despite its smaller HWND.
        inject_pending_zorder(vec![overlay.clone(), tiled.clone(), plain.clone()]);
        let me = pager_me();
        let fulls = vec![pager_full()];
        let mut skipped = Vec::new();
        let mut retained = Vec::new();
        let observed = state
            .observe(&me, &fulls, &mut skipped, &mut retained)
            .expect("injected observation");
        super::super::world_tick::dispatch_test_observation(
            &mut state,
            &observed,
            &retained,
            &seed_areas,
            0,
            None,
            0,
        )
        .expect("seed converges");
        // The kept overlay resolves through the retained last-live frame.
        let reply = state.world.last_reply().expect("applied reply");
        let painted: Vec<(&str, tiler_core::geometry::Rect)> = reply
            .presentation
            .pager
            .iter()
            .flat_map(|screen| screen.workspaces.iter())
            .flat_map(|workspace| workspace.windows.iter())
            .map(|window| (window.window.0.as_str(), window.frame))
            .collect();
        assert!(
            painted.contains(&("tok-creation-overlay", overlay_frame)),
            "overlay paints: {painted:?}"
        );
        let pager = pager_frame_for(&state, &output);
        let cell = pager
            .cells
            .iter()
            .find(|cell| !cell.mini_keys.is_empty())
            .expect("active cell carries the members");
        // Paint order is bottom first, so the topmost overlay paints last.
        assert_eq!(cell.mini_keys, vec![plain, tiled, overlay]);
        clear_pending_seams();
    }

    fn paint_keys(state: &super::TileLoop, output: &str) -> Vec<crate::native_guards::WindowKey> {
        pager_frame_for(state, output)
            .cells
            .into_iter()
            .find(|cell| !cell.mini_keys.is_empty())
            .map(|cell| cell.mini_keys)
            .unwrap_or_default()
    }

    #[test]
    fn pager_retains_hidden_order_prunes_and_reuses() {
        use tiler_core::geometry::Rect;
        clear_pending_seams();
        let mut state = test_state();
        let output = "mon-zhide".to_owned();
        state.ensure_device(&output);
        let mk = |hwnd: u64, creation: &str| crate::native_guards::WindowKey {
            hwnd,
            pid: 7,
            creation: creation.to_owned(),
        };
        let x = mk(901, "creation-x");
        let y = mk(902, "creation-y");
        let me = pager_me();
        let fulls = vec![pager_full()];
        let frame_x = Rect {
            x: 0,
            y: 0,
            w: 960,
            h: 540,
        };
        let frame_y = Rect {
            x: 960,
            y: 0,
            w: 960,
            h: 540,
        };
        // Saved tile slots so hidden members still resolve miniatures
        // through the portable fallback, as staged by assignment on live
        // ticks (injected observation alone stages no slots).
        state
            .member_tokens
            .insert(x.clone(), "tok-creation-x".to_owned());
        state
            .member_tokens
            .insert(y.clone(), "tok-creation-y".to_owned());
        state
            .member_rects
            .insert("tok-creation-x".to_owned(), frame_x);
        state
            .member_rects
            .insert("tok-creation-y".to_owned(), frame_y);
        // Genuine world seeding: dispatch the tick-1 roster through the
        // loop's own owner so the retained-order roster below reads real
        // engine homing (absence never closes: the engine keeps x homed).
        let seed_areas = vec![super::MonitorArea {
            device: output.clone(),
            work: pager_full(),
            full: pager_full(),
            dpi: 96,
        }];
        super::super::world_tick::dispatch_test_observation(
            &mut state,
            &[
                live_observed_hwnd(901, 7, "creation-x", frame_x),
                live_observed_hwnd(902, 7, "creation-y", frame_y),
            ],
            &[],
            &seed_areas,
            0,
            None,
            0,
        );
        // Tick 1: both visible, native top-to-bottom [x, y].
        inject_pending_observe(
            vec![
                live_observed_hwnd(901, 7, "creation-x", frame_x),
                live_observed_hwnd(902, 7, "creation-y", frame_y),
            ],
            Vec::new(),
            false,
        );
        let mut skipped = Vec::new();
        let mut retained = Vec::new();
        state
            .observe(&me, &fulls, &mut skipped, &mut retained)
            .expect("tick 1");
        // Native top-to-bottom [x, y] paints bottom first.
        assert_eq!(paint_keys(&state, &output), vec![y.clone(), x.clone()]);
        // Tick 2: x hidden (still assigned, absent from the enumeration).
        // No re-dispatch here: the seed reply already retains the slot and
        // the snapshot, painting bottom first again.
        inject_pending_observe(
            vec![live_observed_hwnd(902, 7, "creation-y", frame_y)],
            Vec::new(),
            false,
        );
        state
            .observe(&me, &fulls, &mut skipped, &mut retained)
            .expect("tick 2");
        let reply = state.world.last_reply().expect("applied reply");
        for (token, frame) in [("tok-creation-y", frame_y), ("tok-creation-x", frame_x)] {
            assert!(
                reply
                    .presentation
                    .pager
                    .iter()
                    .flat_map(|screen| screen.workspaces.iter())
                    .flat_map(|workspace| workspace.windows.iter())
                    .any(|window| window.window.0 == token && window.frame == frame),
                "{token} keeps its retained frame"
            );
        }
        assert_eq!(paint_keys(&state, &output), vec![y.clone(), x.clone()]);
        // Tick 3: x closed (membership gone) prunes the retained slot on
        // the next dispatch.
        assert!(state.forget_member(&x));
        inject_pending_observe(
            vec![live_observed_hwnd(902, 7, "creation-y", frame_y)],
            Vec::new(),
            false,
        );
        let observed = state
            .observe(&me, &fulls, &mut skipped, &mut retained)
            .expect("tick 3");
        super::super::world_tick::dispatch_test_observation(
            &mut state,
            &observed,
            &retained,
            &seed_areas,
            0,
            None,
            0,
        )
        .expect("tick 3 converges");
        assert_eq!(paint_keys(&state, &output), vec![y.clone()]);
        // Tick 4: a recycled HWND with a new creation is a new identity in
        // the deterministic fallback, never the stale slot.
        let x2 = mk(901, "creation-x2");
        state
            .member_tokens
            .insert(x2.clone(), "tok-creation-x2".to_owned());
        // Genuine world seeding for the recycled identity: the bound but
        // unobserved lifetime holds as unreadable, so the engine homes it
        // and the roster below resolves the new identity.
        let seed_areas = vec![super::MonitorArea {
            device: output.clone(),
            work: pager_full(),
            full: pager_full(),
            dpi: 96,
        }];
        super::super::world_tick::dispatch_test_observation(
            &mut state,
            &[live_observed_hwnd(902, 7, "creation-y", frame_y)],
            &[],
            &seed_areas,
            0,
            None,
            0,
        );
        inject_pending_observe(
            vec![live_observed_hwnd(902, 7, "creation-y", frame_y)],
            Vec::new(),
            false,
        );
        state
            .observe(&me, &fulls, &mut skipped, &mut retained)
            .expect("tick 4");
        // A recycled HWND with a new creation is a new identity with no
        // frame yet: only the live member paints, never the stale slot.
        let reply = state.world.last_reply().expect("applied reply");
        assert!(
            reply
                .presentation
                .pager
                .iter()
                .flat_map(|screen| screen.workspaces.iter())
                .flat_map(|workspace| workspace.windows.iter())
                .all(|window| window.window.0 != "tok-creation-x2"),
            "recycled identity paints nothing until admitted"
        );
        assert_eq!(paint_keys(&state, &output), vec![y.clone()]);
        clear_pending_seams();
    }

    #[test]
    fn pager_orders_first_paint_from_retained_slot() {
        use tiler_core::geometry::Rect;
        clear_pending_seams();
        let mut state = test_state();
        let output = "mon-zfirst".to_owned();
        state.ensure_device(&output);
        let mk = |hwnd: u64, creation: &str| crate::native_guards::WindowKey {
            hwnd,
            pid: 7,
            creation: creation.to_owned(),
        };
        // Inverted HWND order: the topmost window carries the smallest HWND,
        // so the deterministic key fallback would paint the wrong order.
        let top = mk(810, "creation-first-top");
        let bottom = mk(820, "creation-first-bottom");
        let alien = mk(830, "creation-first-alien");
        let top_frame = Rect {
            x: 0,
            y: 0,
            w: 960,
            h: 540,
        };
        let bottom_frame = Rect {
            x: 960,
            y: 0,
            w: 960,
            h: 540,
        };
        let alien_frame = Rect {
            x: 0,
            y: 540,
            w: 960,
            h: 540,
        };
        // Tick 1: neither member assigned yet; the alien is never admitted.
        inject_pending_observe(
            vec![
                live_observed_hwnd(810, 7, "creation-first-top", top_frame),
                live_observed_hwnd(820, 7, "creation-first-bottom", bottom_frame),
                live_observed_hwnd(830, 7, "creation-first-alien", alien_frame),
            ],
            Vec::new(),
            false,
        );
        inject_pending_zorder(vec![top.clone(), bottom.clone(), alien.clone()]);
        let me = pager_me();
        let fulls = vec![pager_full()];
        let mut skipped = Vec::new();
        let mut retained = Vec::new();
        state
            .observe(&me, &fulls, &mut skipped, &mut retained)
            .expect("tick 1");
        // Fresh verified candidates hold a core order slot even though
        // admission has not assigned them yet; nothing renders (no applied
        // reply yet).
        assert!(
            state.world.last_reply().is_none(),
            "unadmitted candidates never render"
        );
        // Admission binds the members and stages their slots, then the
        // world dispatch homes them; the next observation forwards the
        // slots, so the first paint arrives in retained native order.
        state
            .member_tokens
            .insert(top.clone(), "tok-creation-first-top".to_owned());
        state
            .member_tokens
            .insert(bottom.clone(), "tok-creation-first-bottom".to_owned());
        state
            .member_rects
            .insert("tok-creation-first-top".to_owned(), top_frame);
        state
            .member_rects
            .insert("tok-creation-first-bottom".to_owned(), bottom_frame);
        let seed_areas = vec![super::MonitorArea {
            device: output.clone(),
            work: pager_full(),
            full: pager_full(),
            dpi: 96,
        }];
        super::super::world_tick::dispatch_test_observation(
            &mut state,
            &[
                live_observed_hwnd(810, 7, "creation-first-top", top_frame),
                live_observed_hwnd(820, 7, "creation-first-bottom", bottom_frame),
            ],
            &[],
            &seed_areas,
            0,
            None,
            0,
        );
        // Tick 2: the bottom window hides right after admission (still
        // assigned, absent from the enumeration) while the never-admitted
        // alien is absent and prunes. The retained slot keeps the native
        // order; the slot snapshot resolves the hidden miniature.
        inject_pending_observe(
            vec![live_observed_hwnd(810, 7, "creation-first-top", top_frame)],
            Vec::new(),
            false,
        );
        inject_pending_zorder(vec![top.clone()]);
        state
            .observe(&me, &fulls, &mut skipped, &mut retained)
            .expect("tick 2");
        let pager = pager_frame_for(&state, &output);
        let cell = pager
            .cells
            .iter()
            .find(|cell| !cell.mini_keys.is_empty())
            .expect("admitted members paint on the first frame");
        // Native paint order despite the inverted HWNDs; the never-admitted
        // alien renders nothing.
        assert_eq!(cell.mini_keys, vec![bottom.clone(), top.clone()]);
        assert!(!cell.mini_keys.contains(&alien));
        let cell_rect = cell.rect;
        assert_eq!(
            cell.minis,
            vec![
                crate::pager::miniature(
                    cell_rect,
                    pager_full(),
                    bottom_frame,
                    crate::pager::PAGER_BASE_DPI
                ),
                crate::pager::miniature(
                    cell_rect,
                    pager_full(),
                    top_frame,
                    crate::pager::PAGER_BASE_DPI
                ),
            ]
        );
        // Tick 3: both visible again; the live frames take over in the same
        // native order and the alien stays pruned.
        inject_pending_observe(
            vec![
                live_observed_hwnd(810, 7, "creation-first-top", top_frame),
                live_observed_hwnd(820, 7, "creation-first-bottom", bottom_frame),
            ],
            Vec::new(),
            false,
        );
        inject_pending_zorder(vec![top.clone(), bottom.clone()]);
        state
            .observe(&me, &fulls, &mut skipped, &mut retained)
            .expect("tick 3");
        assert_eq!(paint_keys(&state, &output), vec![bottom, top]);
        clear_pending_seams();
    }

    /// Focus-rig for the pager-cell payload tests: two members homed on the
    /// initial current workspace with the native foreground on A, driven
    /// through the loop's own observe plus the world dispatch (genuine
    /// engine homing, never fabricated adapter state). Returns the loop,
    /// identity, ledger, dir, output, both member keys, and the shared
    /// frame. Callers select through `run_world_command` with an explicit
    /// (possibly stale) foreground HWND.
    fn focus_rig() -> (
        super::TileLoop,
        crate::model::ProcessIdentity,
        crate::storage::LedgerStore,
        std::path::PathBuf,
        String,
        crate::native_guards::WindowKey,
        crate::native_guards::WindowKey,
    ) {
        clear_pending_seams();
        let _ = crate::ffi::take_taskbar_events();
        if let Ok(mut pending) = super::observe::hook_queue().lock() {
            pending.clear();
        }
        let mut state = test_state();
        let me = pager_me();
        static FOCUS_RIG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = FOCUS_RIG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "tiler-pager-focus-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            seq
        ));
        let store = crate::storage::LedgerStore::open(&tmp).expect("ledger temp dir");
        let output = "mon-focus".to_owned();
        state.ensure_device(&output);
        let frame = tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 960,
            h: 540,
        };
        let key_a = crate::native_guards::WindowKey {
            hwnd: 911,
            pid: 7,
            creation: "creation-fa".to_owned(),
        };
        let key_b = crate::native_guards::WindowKey {
            hwnd: 912,
            pid: 7,
            creation: "creation-fb".to_owned(),
        };
        state
            .member_tokens
            .insert(key_a.clone(), "tok-creation-fa".to_owned());
        state
            .member_tokens
            .insert(key_b.clone(), "tok-creation-fb".to_owned());
        state
            .member_rects
            .insert("tok-creation-fa".to_owned(), frame);
        state
            .member_rects
            .insert("tok-creation-fb".to_owned(), frame);
        // Fixture tags: bound member tags let hint lanes build (and the
        // injected live-tag seam below proves the same lifetime), like
        // production admission stamps.
        state
            .member_tags
            .insert(key_a.clone(), "tag-creation-fa".to_owned());
        state
            .member_tags
            .insert(key_b.clone(), "tag-creation-fb".to_owned());
        let areas = vec![super::MonitorArea {
            device: output.clone(),
            work: pager_full(),
            full: pager_full(),
            dpi: 96,
        }];
        inject_pending_tag(911, Some("tag-creation-fa".to_owned()));
        inject_pending_tag(912, Some("tag-creation-fb".to_owned()));
        inject_pending_observe(
            vec![
                live_observed_hwnd(911, 7, "creation-fa", frame),
                live_observed_hwnd(912, 7, "creation-fb", frame),
            ],
            Vec::new(),
            false,
        );
        inject_pending_zorder(vec![key_a.clone(), key_b.clone()]);
        let fulls = vec![pager_full()];
        let mut skipped = Vec::new();
        let mut retained = Vec::new();
        let observed = state
            .observe(&me, &fulls, &mut skipped, &mut retained)
            .expect("seed observation");
        super::super::world_tick::dispatch_test_observation(
            &mut state, &observed, &retained, &areas, 911, None, 0,
        )
        .expect("seed converges");
        // Hermetic insurance like `pager_rig`: later accidental dispatches
        // observe nothing.
        inject_pending_observe(Vec::new(), Vec::new(), false);
        (state, me, store, tmp, output, key_a, key_b)
    }

    /// Production select through the world owner: core views move
    /// immediately (logical authority). Offline the reply foreground is
    /// always empty (presentation ingress needs a live read), so stale
    /// epochs pass their tick-time token explicitly to the shared mapper
    /// below - the token production would carry same-report.
    fn focus_select(
        state: &mut super::TileLoop,
        me: &crate::model::ProcessIdentity,
        store: &crate::storage::LedgerStore,
        dir: &std::path::Path,
        output: &str,
        target: &str,
        frame: tiler_core::geometry::Rect,
    ) {
        let areas = vec![super::MonitorArea {
            device: output.to_owned(),
            work: pager_full(),
            full: pager_full(),
            dpi: 96,
        }];
        let fulls = vec![pager_full()];
        let mut observed = vec![
            live_observed_hwnd(911, 7, "creation-fa", frame),
            live_observed_hwnd(912, 7, "creation-fb", frame),
        ];
        let ctx = super::ActionCtx {
            correlation: "pager-focus-test".to_owned(),
            tick: state.tick,
            queued_at: std::time::Instant::now(),
            start: std::time::Instant::now(),
        };
        let effect = super::super::workspace_do_select(
            state,
            me,
            store,
            dir,
            &fulls,
            &areas,
            &mut observed,
            &[],
            output,
            target,
            None,
            &ctx,
        );
        assert_eq!(effect.outcome, "ok", "select dispatches to {target}");
        inject_pending_observe(Vec::new(), Vec::new(), false);
    }

    fn frame_of_focus() -> tiler_core::geometry::Rect {
        tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 960,
            h: 540,
        }
    }

    #[test]
    fn pager_cells_departed_workspace_never_focused_despite_stale_foreground() {
        // Same-report focus/view epoch through genuine core projection
        // plus the shared production mapper: after selecting away, the
        // tick-time foreground still names A's window on the departed
        // workspace (offline the reply foreground is always empty because
        // presentation ingress needs a live read, so the stale token
        // production would carry same-report passes explicitly - the
        // mapping itself is never reimplemented). The departed cell
        // keeps the real miniature (the stale token resolves) but never
        // the focus mark; nothing else marks either.
        let (mut state, me, store, dir, output, key_a, _) = focus_rig();
        let frame = frame_of_focus();
        let current = state.active_view(&output).expect("seeded view");
        let target = state
            .workspace_ids(&output)
            .into_iter()
            .find(|id| id != &current)
            .expect("second workspace");
        focus_select(&mut state, &me, &store, &dir, &output, &target, frame);
        assert_eq!(state.active_view(&output).as_deref(), Some(target.as_str()));
        let reply = state.world.last_reply().expect("applied reply");
        let screen = reply
            .presentation
            .pager
            .iter()
            .find(|screen| screen.output == state.wire_of(&output).expect("device mapped"))
            .expect("core screen");
        assert_eq!(
            screen
                .workspaces
                .iter()
                .find(|workspace| workspace.current)
                .map(|workspace| workspace.id.as_str()),
            Some(target.as_str()),
            "core projection moved the current mark"
        );
        // Stale tick-time token production carries same-report: A is still
        // the native foreground while the views already moved.
        let pager = focus_pager_for(&state, &output, "tok-creation-fa");
        let departed = pager
            .cells
            .iter()
            .zip(pager.ids.iter())
            .find(|(_, id)| id.as_str() == current.as_str())
            .map(|(cell, _)| cell)
            .expect("departed workspace keeps its cell");
        assert!(
            departed.mini_keys.contains(&key_a),
            "stale token resolves to the real miniature: {:?}",
            departed.mini_keys
        );
        assert!(
            departed.mini_focused.iter().all(|focused| !focused),
            "departed cell never focused: {:?}",
            departed.mini_focused
        );
        assert!(
            pager
                .cells
                .iter()
                .flat_map(|cell| cell.mini_focused.iter())
                .all(|focused| !focused),
            "stale focus marks nothing until catch-up"
        );
        // The trace payload logs these actual cell fields (verbatim, no
        // recompute): departed cell present, non-current, and unmarked.
        let value = pager_cells_trace_value(
            std::slice::from_ref(&pager),
            &|device| state.output_token(device),
            &|device, workspace| state.workspace_token(device, workspace),
            &|key| state.member_tokens.get(key).cloned(),
            state.tick,
            reply.based_on_observation_seq,
            reply.state_revision,
            &reply.request_id,
        );
        assert_eq!(value["event"], serde_json::json!("pager-cells"));
        assert_eq!(
            value["observation"],
            serde_json::json!(reply.based_on_observation_seq)
        );
        assert_eq!(value["revision"], serde_json::json!(reply.state_revision));
        assert_eq!(value["request"], serde_json::json!(reply.request_id));
        let cells = value["outputs"][0]["cells"]
            .as_array()
            .expect("traced cells");
        assert_eq!(cells.len(), pager.cells.len());
        for cell in cells {
            assert_eq!(cell["focused"], serde_json::json!(false));
            assert_eq!(cell["focused_total"], serde_json::json!(0));
        }
        clear_pending_seams();
    }

    #[test]
    fn pager_cells_current_focus_catch_up_retained() {
        // Returning to the departed workspace with the native foreground
        // back on A marks exactly A's miniature on the current cell; the
        // other cell stays unmarked. The epoch gate must not swallow the
        // genuine catch-up.
        let (mut state, me, store, dir, output, key_a, _) = focus_rig();
        let frame = frame_of_focus();
        let home = state.active_view(&output).expect("seeded view");
        let target = state
            .workspace_ids(&output)
            .into_iter()
            .find(|id| id != &home)
            .expect("second workspace");
        focus_select(&mut state, &me, &store, &dir, &output, &target, frame);
        focus_select(&mut state, &me, &store, &dir, &output, &home, frame);
        assert_eq!(state.active_view(&output).as_deref(), Some(home.as_str()));
        // Native focus caught up with the returned view: A is current
        // again, so the shared mapper marks exactly its miniature.
        let pager = focus_pager_for(&state, &output, "tok-creation-fa");
        let current = pager.cells[pager.active_index].clone();
        assert_eq!(pager.ids[pager.active_index], home);
        let position = current
            .mini_keys
            .iter()
            .position(|key| key == &key_a)
            .expect("A paints on its home workspace");
        assert!(
            current.mini_focused[position],
            "catch-up marks the current miniature"
        );
        assert_eq!(
            current
                .mini_focused
                .iter()
                .filter(|focused| **focused)
                .count(),
            1,
            "exactly one focus mark: {:?}",
            current.mini_focused
        );
        for (index, cell) in pager.cells.iter().enumerate() {
            if index != pager.active_index {
                assert!(
                    cell.mini_focused.iter().all(|focused| !focused),
                    "non-current cell stays unmarked"
                );
            }
        }
        clear_pending_seams();
    }

    #[test]
    fn pager_cells_zero_and_unknown_focus_stay_unmarked() {
        // Empty foreground (unmanaged/departed/unknown token) focuses
        // nothing: no guess, no desire read.
        let (mut state, _, _, _, output, _, _) = focus_rig();
        let areas = vec![super::MonitorArea {
            device: output.clone(),
            work: pager_full(),
            full: pager_full(),
            dpi: 96,
        }];
        let frame = frame_of_focus();
        let observed = vec![
            live_observed_hwnd(911, 7, "creation-fa", frame),
            live_observed_hwnd(912, 7, "creation-fb", frame),
        ];
        super::super::world_tick::dispatch_test_observation(
            &mut state,
            &observed,
            &[],
            &areas,
            0,
            None,
            1,
        );
        let reply = state.world.last_reply().expect("applied reply");
        assert!(
            reply.presentation.foreground.is_empty(),
            "zero foreground: {:?}",
            reply.presentation.foreground
        );
        let pager = pager_frame_for(&state, &output);
        assert!(
            !pager.cells.is_empty(),
            "cells still render with zero focus"
        );
        assert!(
            pager
                .cells
                .iter()
                .flat_map(|cell| cell.mini_focused.iter())
                .all(|focused| !focused),
            "zero focus stays unmarked"
        );
        clear_pending_seams();
    }

    #[test]
    fn pager_cells_trace_is_bounded_change_gated_and_leak_free() {
        use crate::pager::{
            PagerContentMiniature, PagerContentWorkspace, build_output_pager_from_content,
        };
        use std::collections::HashMap;
        // Nine workspaces with nine miniatures on the first cell: both
        // dimensions exceed the trace cap.
        let ids: Vec<String> = (1..=9).map(|n| format!("ws-{n}")).collect();
        let mut content: Vec<PagerContentWorkspace> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| PagerContentWorkspace {
                id: id.clone(),
                ordinal: index as u32 + 1,
                current: index == 0,
                windows: Vec::new(),
            })
            .collect();
        for n in 0..9u64 {
            content[0].windows.push(PagerContentMiniature {
                key: crate::native_guards::WindowKey {
                    hwnd: 100 + n,
                    pid: 7,
                    creation: format!("c{n}"),
                },
                rect: tiler_core::geometry::Rect {
                    x: 0,
                    y: 0,
                    w: 480,
                    h: 270,
                },
                focused: n == 0,
            });
        }
        let pager = build_output_pager_from_content(
            &content,
            &HashMap::new(),
            "mon-a",
            pager_full(),
            &pager_bar(),
            (0xbd, 0x93, 0xf9),
            None,
        )
        .expect("crowded strip fits");
        assert_eq!(pager.cells.len(), 9);
        let value = pager_cells_trace_value(
            std::slice::from_ref(&pager),
            &|device| format!("wire-{device}"),
            &|_, workspace| workspace.to_owned(),
            &|_| None,
            7,
            42,
            43,
            "req-cells",
        );
        assert_eq!(value["event"], serde_json::json!("pager-cells"));
        assert_eq!(value["tick"], serde_json::json!(7));
        assert_eq!(value["observation"], serde_json::json!(42));
        assert_eq!(value["revision"], serde_json::json!(43));
        assert_eq!(value["outputs_total"], serde_json::json!(1));
        assert_eq!(value["outputs_omitted"], serde_json::json!(0));
        assert_eq!(
            value["outputs"][0]["output"],
            serde_json::json!("wire-mon-a")
        );
        assert_eq!(
            value["outputs"][0]["dpi"],
            serde_json::json!(96),
            "cell layout dpi rides the payload"
        );
        let cells = value["outputs"][0]["cells"]
            .as_array()
            .expect("traced cells");
        assert_eq!(cells.len(), super::MAX_PAGER_CELLS_TRACE_CELLS);
        assert_eq!(value["outputs"][0]["cells_total"], serde_json::json!(9));
        assert_eq!(value["outputs"][0]["cells_omitted"], serde_json::json!(1));
        assert_eq!(cells[0]["ord"], serde_json::json!(1));
        assert_eq!(cells[0]["ws"], serde_json::json!("ws-1"));
        assert_eq!(cells[0]["cur"], serde_json::json!(true));
        assert_eq!(cells[0]["focused"], serde_json::json!(true));
        assert_eq!(cells[0]["focused_total"], serde_json::json!(1));
        assert_eq!(cells[0]["minis_total"], serde_json::json!(9));
        assert_eq!(cells[0]["minis_omitted"], serde_json::json!(1));
        assert_eq!(
            cells[0]["minis"].as_array().expect("marks").len(),
            super::MAX_PAGER_CELLS_TRACE_MINIS
        );
        assert_eq!(
            cells[0]["mini_rects"].as_array().expect("rects").len(),
            super::MAX_PAGER_CELLS_TRACE_MINIS
        );
        assert_eq!(
            cells[0]["mini_windows"].as_array().expect("tokens").len(),
            super::MAX_PAGER_CELLS_TRACE_MINIS
        );
        assert_eq!(
            cells[0]["mini_frames"].as_array().expect("sources").len(),
            super::MAX_PAGER_CELLS_TRACE_MINIS
        );
        // Raw source rects ride the payload verbatim: the exact content
        // rects the miniatures were projected from.
        for frame in cells[0]["mini_frames"].as_array().expect("sources") {
            assert_eq!(frame["x"], serde_json::json!(0));
            assert_eq!(frame["y"], serde_json::json!(0));
            assert_eq!(frame["w"], serde_json::json!(480));
            assert_eq!(frame["h"], serde_json::json!(270));
        }
        // Miniature rects carry real cell-space geometry: non-degenerate and
        // contained in the logged cell rect.
        let cell_rect = cells[0]["rect"].as_object().expect("cell rect");
        let cw = cell_rect["w"].as_i64().expect("cell w");
        let ch = cell_rect["h"].as_i64().expect("cell h");
        assert!(cw > 0 && ch > 0, "cell rect degenerate");
        for rect in cells[0]["mini_rects"].as_array().expect("rects") {
            let w = rect["w"].as_i64().expect("mini w");
            let h = rect["h"].as_i64().expect("mini h");
            assert!(w >= 2 && h >= 2, "miniature degenerate: {rect}");
            assert!(w <= cw && h <= ch, "miniature escapes cell: {rect}");
        }
        // Unmapped keys (no member token) surface as null, never a guessed
        // token and never native identity.
        for token in cells[0]["mini_windows"].as_array().expect("tokens") {
            assert!(token.is_null(), "unmapped miniature must be null: {token}");
        }
        for cell in cells.iter().skip(1) {
            assert_eq!(cell["focused"], serde_json::json!(false));
        }
        // No native identity anywhere in the payload: no HWNDs, PIDs,
        // creations, paths, or titles. Opaque window tokens (the same ids
        // already carried by `world-apply` desired rows) are the only
        // identity, so miniature focus can join exactly.
        let rendered = serde_json::to_string(&value).expect("trace serializes");
        for forbidden in ["hwnd", "pid", "creation", "exe", "\\"] {
            assert!(
                !rendered.to_lowercase().contains(forbidden),
                "trace leaks {forbidden}: {rendered}"
            );
        }
        // Change-gated emission over the real `emit_pager_cells` path:
        // baseline logs once, identical repeats (even under a new tick or
        // reply) stay silent, a focus flip re-logs once.
        let mut gate_state = test_state();
        gate_state.trace = true;
        static TRACE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = TRACE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tiler-pager-cells-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            seq
        ));
        std::fs::create_dir_all(&dir).expect("trace log dir");
        let log = dir.join("run.log");
        let mut owner = crate::owner_log::OwnerLog::proof_at(&log);
        assert_eq!(gate_state.pager_cells_last, None);
        emit_pager_cells(
            &mut gate_state,
            std::slice::from_ref(&pager),
            &owner,
            7,
            42,
            43,
            "req-cells",
        );
        assert_eq!(
            gate_lines_synced(&mut owner, &dir, &log).len(),
            1,
            "baseline logs once"
        );
        emit_pager_cells(
            &mut gate_state,
            std::slice::from_ref(&pager),
            &owner,
            8,
            44,
            45,
            "req-cells",
        );
        assert_eq!(
            gate_lines_synced(&mut owner, &dir, &log).len(),
            1,
            "identical cells stay silent under a new tick and reply"
        );
        let mut flipped = pager.clone();
        flipped.cells[1].mini_focused = vec![true];
        emit_pager_cells(
            &mut gate_state,
            std::slice::from_ref(&flipped),
            &owner,
            8,
            44,
            45,
            "req-cells",
        );
        assert_eq!(
            gate_lines_synced(&mut owner, &dir, &log).len(),
            2,
            "focus flip re-logs"
        );
        emit_pager_cells(
            &mut gate_state,
            std::slice::from_ref(&flipped),
            &owner,
            8,
            44,
            45,
            "req-cells",
        );
        assert_eq!(
            gate_lines_synced(&mut owner, &dir, &log).len(),
            2,
            "repeat stays silent"
        );
        // A focus flip at the SAME tick and reply still re-logs: the gate
        // keys on payload only, so a same-revision renderer update is never
        // swallowed by tick/reply identity.
        let mut same_rev = flipped.clone();
        same_rev.cells[1].mini_focused = vec![false];
        same_rev.cells[0].mini_focused = vec![true];
        emit_pager_cells(
            &mut gate_state,
            std::slice::from_ref(&same_rev),
            &owner,
            8,
            44,
            45,
            "req-cells",
        );
        assert_eq!(
            gate_lines_synced(&mut owner, &dir, &log).len(),
            3,
            "same-revision flip re-logs"
        );
        // Omitted growth past the output cap re-logs even when the first
        // eight outputs are byte-identical: the top-level counts ride the
        // gate, while tick and reply identity never do.
        fn trace_only_pager(output: &str) -> crate::pager::OutputPager {
            use crate::pager::PagerCell;
            crate::pager::OutputPager {
                output: output.to_owned(),
                strip: tiler_core::geometry::Rect {
                    x: 0,
                    y: 0,
                    w: 72,
                    h: 40,
                },
                ids: vec!["ws-1".to_owned()],
                cells: vec![PagerCell {
                    rect: tiler_core::geometry::Rect {
                        x: 0,
                        y: 0,
                        w: 72,
                        h: 40,
                    },
                    active: true,
                    ordinal: 1,
                    minis: Vec::new(),
                    mini_focused: Vec::new(),
                    mini_keys: Vec::new(),
                    mini_sources: Vec::new(),
                    mini_icons: Vec::new(),
                }],
                active_index: 0,
                drawn_rev: None,
                dpi: 96,
                focused_highlight: (0xbd, 0x93, 0xf9),
            }
        }
        let nine: Vec<crate::pager::OutputPager> = (0..9)
            .map(|n| trace_only_pager(&format!("mon-{n}")))
            .collect();
        let mut ten = nine.clone();
        ten.push(trace_only_pager("mon-9"));
        emit_pager_cells(&mut gate_state, &nine, &owner, 10, 50, 51, "req-cells");
        assert_eq!(
            gate_lines_synced(&mut owner, &dir, &log).len(),
            4,
            "nine-output baseline logs"
        );
        emit_pager_cells(&mut gate_state, &ten, &owner, 10, 50, 51, "req-cells");
        assert_eq!(
            gate_lines_synced(&mut owner, &dir, &log).len(),
            5,
            "omitted growth re-logs with identical first eight"
        );
        emit_pager_cells(&mut gate_state, &ten, &owner, 11, 52, 53, "req-cells");
        assert_eq!(
            gate_lines_synced(&mut owner, &dir, &log).len(),
            5,
            "repeat stays silent"
        );
        // Trace off emits nothing and never arms the gate.
        gate_state.trace = false;
        gate_state.pager_cells_last = None;
        emit_pager_cells(
            &mut gate_state,
            std::slice::from_ref(&flipped),
            &owner,
            9,
            46,
            47,
            "req-cells",
        );
        owner.shutdown();
        assert_eq!(gate_lines(&log).len(), 5, "trace off stays silent");
        assert_eq!(gate_state.pager_cells_last, None);
        clear_pending_seams();
    }

    #[test]
    fn paired_world_proof_emits_only_with_cells_change() {
        use crate::pager::{OutputPager, PagerCell};
        fn one_pager(focused: bool) -> OutputPager {
            let rect = tiler_core::geometry::Rect {
                x: 0,
                y: 0,
                w: 72,
                h: 40,
            };
            OutputPager {
                output: "mon-a".to_owned(),
                strip: rect,
                ids: vec!["ws-1".to_owned()],
                cells: vec![PagerCell {
                    rect,
                    active: true,
                    ordinal: 1,
                    minis: vec![rect],
                    mini_focused: vec![focused],
                    mini_keys: Vec::new(),
                    mini_sources: vec![rect],
                    mini_icons: Vec::new(),
                }],
                active_index: 0,
                drawn_rev: None,
                dpi: 96,
                focused_highlight: (0xbd, 0x93, 0xf9),
            }
        }
        fn paired_row(revision: u64, observation: u64) -> serde_json::Value {
            serde_json::json!({
                "event": "world-apply",
                "tick": 7,
                "request": "req-3",
                "revision": revision,
                "observation": observation,
                "delivery": "accepted",
            })
        }
        let mut state = test_state();
        state.trace = true;
        static PAIRED_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = PAIRED_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tiler-pager-paired-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            seq
        ));
        std::fs::create_dir_all(&dir).expect("trace log dir");
        let log = dir.join("run.log");
        let mut owner = crate::owner_log::OwnerLog::proof_at(&log);
        // A fresh accept's stored proof pairs with the payload change that
        // renders its snapshot: one cells line plus the exact stored row
        // marked paired, with the same revision/observation/request.
        state.world.note_trace_proof(Some(paired_row(43, 42)));
        emit_pager_cells(
            &mut state,
            std::slice::from_ref(&one_pager(false)),
            &owner,
            7,
            42,
            43,
            "req-3",
        );
        let lines = gate_lines_synced(&mut owner, &dir, &log);
        assert_eq!(lines.len(), 2, "baseline pairs cells with proof");
        let proof: serde_json::Value = serde_json::from_str(&lines[1]).expect("paired row parses");
        assert_eq!(proof["event"], serde_json::json!("world-apply"));
        assert_eq!(proof["paired"], serde_json::json!(true));
        assert_eq!(proof["revision"], serde_json::json!(43));
        assert_eq!(proof["observation"], serde_json::json!(42));
        assert_eq!(proof["request"], serde_json::json!("req-3"));
        assert_eq!(proof["delivery"], serde_json::json!("accepted"));
        // Identical repeats stay silent: no cells line, no paired row.
        emit_pager_cells(
            &mut state,
            std::slice::from_ref(&one_pager(false)),
            &owner,
            8,
            42,
            43,
            "req-3",
        );
        assert_eq!(
            gate_lines_synced(&mut owner, &dir, &log).len(),
            2,
            "repeat stays silent"
        );
        // Same-revision renderer change re-pairs to the same snapshot.
        emit_pager_cells(
            &mut state,
            std::slice::from_ref(&one_pager(true)),
            &owner,
            8,
            42,
            43,
            "req-3",
        );
        let lines = gate_lines_synced(&mut owner, &dir, &log);
        assert_eq!(lines.len(), 4, "same-revision flip re-pairs");
        let repair: serde_json::Value =
            serde_json::from_str(&lines[3]).expect("repaired row parses");
        assert_eq!(repair["paired"], serde_json::json!(true));
        assert_eq!(repair["revision"], serde_json::json!(43));
        // A newer snapshot without its own proof suppresses the stale
        // pairing: the newer payload logs alone, never with old-world
        // evidence.
        state.world.note_trace_proof(Some(paired_row(99, 98)));
        emit_pager_cells(
            &mut state,
            std::slice::from_ref(&one_pager(false)),
            &owner,
            9,
            42,
            43,
            "req-3",
        );
        let lines = gate_lines_synced(&mut owner, &dir, &log);
        assert_eq!(lines.len(), 5, "stale proof suppresses pairing");
        let lone: serde_json::Value = serde_json::from_str(&lines[4]).expect("lone row parses");
        assert_eq!(lone["event"], serde_json::json!("pager-cells"));
        // A request mismatch suppresses too, even with matching
        // observation and revision: the enforced key is the full triple
        // of the exact reply the pagers were built from.
        state.world.note_trace_proof(Some(paired_row(43, 42)));
        emit_pager_cells(
            &mut state,
            std::slice::from_ref(&one_pager(true)),
            &owner,
            11,
            42,
            43,
            "req-stale",
        );
        let lines = gate_lines_synced(&mut owner, &dir, &log);
        assert_eq!(lines.len(), 6, "request mismatch suppresses pairing");
        let lone: serde_json::Value = serde_json::from_str(&lines[5]).expect("lone row parses");
        assert_eq!(lone["event"], serde_json::json!("pager-cells"));
        assert_eq!(lone["request"], serde_json::json!("req-stale"));
        // No stored proof at all: the payload logs alone.
        state.world.note_trace_proof(None);
        emit_pager_cells(
            &mut state,
            std::slice::from_ref(&one_pager(false)),
            &owner,
            12,
            42,
            43,
            "req-3",
        );
        let lines = gate_lines_synced(&mut owner, &dir, &log);
        assert_eq!(lines.len(), 7, "payload without proof logs alone");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&lines[6]).expect("row parses")["event"],
            serde_json::json!("pager-cells")
        );
        // No stored proof at all: the payload logs alone.
        state.world.note_trace_proof(None);
        emit_pager_cells(
            &mut state,
            std::slice::from_ref(&one_pager(false)),
            &owner,
            12,
            42,
            43,
            "req-3",
        );
        owner.shutdown();
        let lines = gate_lines(&log);
        assert_eq!(lines.len(), 7, "payload without proof logs alone");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&lines[6]).expect("row parses")["event"],
            serde_json::json!("pager-cells")
        );
        clear_pending_seams();
    }

    #[test]
    fn paired_proof_tracks_real_reply_triple_across_accepts() {
        // Integrated accept-to-accept regression with genuine engine
        // replies (the rev39 -> rev40 shape): each fresh accept captures
        // its own proof under trace, and the pump pairs only the proof
        // whose full (request, observation, revision) names the exact
        // reply the pagers were built from.
        let (mut state, me, store, dir, output, _, _) = focus_rig();
        state.trace = true;
        let frame = frame_of_focus();
        let home = state.active_view(&output).expect("seeded view");
        let target = state
            .workspace_ids(&output)
            .into_iter()
            .find(|id| id != &home)
            .expect("second workspace");
        // First accept under trace: the previously silent snapshot captures
        // its proof, bound to its own triple.
        focus_select(&mut state, &me, &store, &dir, &output, &target, frame);
        let reply_b = state.world.last_reply().expect("revB applied").clone();
        let proof_b = state.world.trace_proof().expect("revB proof").clone();
        assert_eq!(proof_b["request"], serde_json::json!(reply_b.request_id));
        assert_eq!(
            proof_b["observation"],
            serde_json::json!(reply_b.based_on_observation_seq)
        );
        assert_eq!(
            proof_b["revision"],
            serde_json::json!(reply_b.state_revision)
        );
        // Second accept replaces the proof with its own triple.
        focus_select(&mut state, &me, &store, &dir, &output, &home, frame);
        let reply_c = state.world.last_reply().expect("revC applied").clone();
        assert_ne!(
            (
                reply_c.request_id.clone(),
                reply_c.based_on_observation_seq,
                reply_c.state_revision
            ),
            (
                reply_b.request_id.clone(),
                reply_b.based_on_observation_seq,
                reply_b.state_revision
            ),
            "test needs two distinct accepts"
        );
        let proof_c = state.world.trace_proof().expect("revC proof").clone();
        assert_eq!(proof_c["request"], serde_json::json!(reply_c.request_id));
        assert_eq!(
            proof_c["observation"],
            serde_json::json!(reply_c.based_on_observation_seq)
        );
        assert_eq!(
            proof_c["revision"],
            serde_json::json!(reply_c.state_revision)
        );
        static TRACK_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = TRACK_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tiler-pager-track-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            seq
        ));
        std::fs::create_dir_all(&dir).expect("trace log dir");
        let log = dir.join("run.log");
        let mut owner = crate::owner_log::OwnerLog::proof_at(&log);
        // Pump the exact revC snapshot the pagers were built from: one
        // cells line plus the revC proof, never the revB row.
        let pager = focus_pager_for(&state, &output, "tok-creation-fa");
        let tick = state.tick;
        emit_pager_cells(
            &mut state,
            std::slice::from_ref(&pager),
            &owner,
            tick,
            reply_c.based_on_observation_seq,
            reply_c.state_revision,
            &reply_c.request_id,
        );
        let lines = gate_lines_synced(&mut owner, &dir, &log);
        assert_eq!(lines.len(), 2, "revC snapshot pairs revC proof");
        let paired: serde_json::Value = serde_json::from_str(&lines[1]).expect("paired row parses");
        assert_eq!(paired["paired"], serde_json::json!(true));
        assert_eq!(paired["request"], serde_json::json!(reply_c.request_id));
        assert_eq!(
            paired["observation"],
            serde_json::json!(reply_c.based_on_observation_seq)
        );
        assert_eq!(
            paired["revision"],
            serde_json::json!(reply_c.state_revision)
        );
        // A stale revB triple against the revC snapshot suppresses: same
        // payload family, older request identity, no old-world evidence.
        // The payload must differ from the last emission so the change
        // gate reaches the guard.
        let mut skewed = pager.clone();
        if skewed.cells[0].mini_focused.is_empty() {
            skewed.cells[0].mini_focused = vec![true];
        } else {
            skewed.cells[0].mini_focused[0] = !skewed.cells[0].mini_focused[0];
        }
        emit_pager_cells(
            &mut state,
            std::slice::from_ref(&skewed),
            &owner,
            tick,
            reply_b.based_on_observation_seq,
            reply_b.state_revision,
            &reply_b.request_id,
        );
        owner.shutdown();
        let lines = gate_lines(&log);
        assert_eq!(lines.len(), 3, "stale triple logs payload alone");
        let lone: serde_json::Value = serde_json::from_str(&lines[2]).expect("lone row parses");
        assert_eq!(lone["event"], serde_json::json!("pager-cells"));
        assert_eq!(lone["request"], serde_json::json!(reply_b.request_id));
        clear_pending_seams();
    }

    #[test]
    fn pager_cells_trace_relogs_on_sub_quantum_source_change() {
        use crate::pager::{
            PagerContentMiniature, PagerContentWorkspace, build_output_pager_from_content,
            miniature,
        };
        use std::collections::HashMap;
        // A 1px source change that quantizes to the identical miniature must
        // still re-log: hidden-frame proof reads `mini_frames`, never the
        // lossy miniature.
        let key = crate::native_guards::WindowKey {
            hwnd: 901,
            pid: 7,
            creation: "creation-x".to_owned(),
        };
        let cell = tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 200,
            h: 40,
        };
        let monitor = tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let before = tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 960,
            h: 540,
        };
        let after = tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 961,
            h: 540,
        };
        assert_eq!(
            miniature(cell, monitor, before, 96),
            miniature(cell, monitor, after, 96),
            "test needs a sub-quantum 1px change"
        );
        let content_of = |rect: tiler_core::geometry::Rect| {
            vec![PagerContentWorkspace {
                id: "ws-1".to_owned(),
                ordinal: 1,
                current: true,
                windows: vec![PagerContentMiniature {
                    key: key.clone(),
                    rect,
                    focused: false,
                }],
            }]
        };
        let frame_of = |rect: tiler_core::geometry::Rect| {
            build_output_pager_from_content(
                &content_of(rect),
                &HashMap::new(),
                "mon-a",
                monitor,
                &pager_bar(),
                (0xbd, 0x93, 0xf9),
                None,
            )
            .expect("fits")
        };
        let first = frame_of(before);
        let second = frame_of(after);
        assert_eq!(first.cells[0].minis, second.cells[0].minis);
        assert_ne!(first.cells[0].mini_sources, second.cells[0].mini_sources);
        let token_of = |_: &crate::native_guards::WindowKey| Some("tok-x".to_owned());
        let a = pager_cells_trace_value(
            std::slice::from_ref(&first),
            &|device| format!("wire-{device}"),
            &|_, workspace| workspace.to_owned(),
            &token_of,
            7,
            42,
            43,
            "req-cells",
        );
        let b = pager_cells_trace_value(
            std::slice::from_ref(&second),
            &|device| format!("wire-{device}"),
            &|_, workspace| workspace.to_owned(),
            &token_of,
            7,
            42,
            43,
            "req-cells",
        );
        assert_eq!(
            a["outputs"][0]["cells"][0]["mini_rects"],
            b["outputs"][0]["cells"][0]["mini_rects"]
        );
        assert_ne!(
            a["outputs"][0]["cells"][0]["mini_frames"],
            b["outputs"][0]["cells"][0]["mini_frames"]
        );
        assert_eq!(
            b["outputs"][0]["cells"][0]["mini_frames"][0]["w"],
            serde_json::json!(961)
        );
        assert_ne!(
            pager_cells_trace_signature(&a),
            pager_cells_trace_signature(&b),
            "raw source rides the change gate"
        );
        // Request identity rides the logged line but never the gate: the
        // same payload under a re-issued request keeps its signature, so
        // correlation can never force a re-log.
        let rerun = pager_cells_trace_value(
            std::slice::from_ref(&first),
            &|device| format!("wire-{device}"),
            &|_, workspace| workspace.to_owned(),
            &token_of,
            8,
            42,
            43,
            "req-rerun",
        );
        assert_eq!(rerun["request"], serde_json::json!("req-rerun"));
        assert_eq!(
            pager_cells_trace_signature(&a),
            pager_cells_trace_signature(&rerun),
            "request stays outside the change gate"
        );
        let mut gate_state = test_state();
        gate_state.trace = true;
        static RAW_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = RAW_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tiler-pager-raw-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            seq
        ));
        std::fs::create_dir_all(&dir).expect("trace log dir");
        let log = dir.join("run.log");
        let owner = crate::owner_log::OwnerLog::proof_at(&log);
        emit_pager_cells(
            &mut gate_state,
            std::slice::from_ref(&first),
            &owner,
            7,
            42,
            43,
            "req-cells",
        );
        emit_pager_cells(
            &mut gate_state,
            std::slice::from_ref(&second),
            &owner,
            7,
            42,
            43,
            "req-cells",
        );
        owner.shutdown();
        assert_eq!(gate_lines(&log).len(), 2, "1px source change re-logs");
        clear_pending_seams();
    }

    /// Legacy elevation bool table through the production probe path: every
    /// skip case and every fail-closed leg keeps its exact bool while the
    /// detail names the firing leg and the category names the OS integrity
    /// level independently (medium-plus stays non-elevated, gaps report
    /// unknown). Fully offline via scripted native inputs.
    #[allow(clippy::type_complexity)]
    #[test]
    fn elevated_probe_preserves_legacy_bool_table() {
        // (foreground, pid, open_ok, integrity, expected bool, detail, open,
        //  integrity-read, integrity category).
        let table: Vec<(
            u64,
            u32,
            bool,
            Option<std::result::Result<u32, ()>>,
            bool,
            &str,
            &str,
            &str,
            &str,
        )> = vec![
            (
                0,
                0,
                false,
                None,
                false,
                "no-foreground",
                "skipped",
                "skipped",
                "unknown",
            ),
            (
                6101, 0, false, None, false, "no-pid", "skipped", "skipped", "unknown",
            ),
            (
                6101,
                5009,
                false,
                None,
                false,
                "own-process",
                "skipped",
                "skipped",
                "unknown",
            ),
            (
                6101,
                42,
                false,
                None,
                true,
                "process-open-failed",
                "open-failed",
                "skipped",
                "unknown",
            ),
            (
                6101,
                42,
                true,
                None,
                true,
                "integrity-read-failed",
                "opened",
                "read-failed",
                "unknown",
            ),
            (
                6101,
                42,
                true,
                Some(Err(())),
                true,
                "integrity-read-failed",
                "opened",
                "read-failed",
                "unknown",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(8192)),
                false,
                "medium",
                "opened",
                "ok",
                "medium",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(10000)),
                false,
                "medium",
                "opened",
                "ok",
                "unknown",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(12287)),
                false,
                "medium",
                "opened",
                "ok",
                "unknown",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(8448)),
                false,
                "medium",
                "opened",
                "ok",
                "medium-plus",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(9000)),
                false,
                "medium",
                "opened",
                "ok",
                "unknown",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(0)),
                true,
                "non-medium",
                "opened",
                "ok",
                "untrusted",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(500)),
                true,
                "non-medium",
                "opened",
                "ok",
                "unknown",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(4096)),
                true,
                "non-medium",
                "opened",
                "ok",
                "low",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(5000)),
                true,
                "non-medium",
                "opened",
                "ok",
                "low",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(12288)),
                true,
                "non-medium",
                "opened",
                "ok",
                "high",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(16384)),
                true,
                "non-medium",
                "opened",
                "ok",
                "system",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(20000)),
                true,
                "non-medium",
                "opened",
                "ok",
                "system",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(20480)),
                true,
                "non-medium",
                "opened",
                "ok",
                "protected",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(25000)),
                true,
                "non-medium",
                "opened",
                "ok",
                "unknown",
            ),
        ];
        let me = pager_me();
        for (foreground, pid, open_ok, integrity, elevated, detail, open, read, category) in table {
            clear_pending_seams();
            inject_pending_elev_probe(foreground, pid, open_ok, integrity);
            let probe = foreground_elevated_detailed(&me);
            assert_eq!(probe.elevated, elevated, "bool for {detail}");
            assert_eq!(
                foreground_elevated(&me),
                elevated,
                "wrapper bool for {detail}"
            );
            assert_eq!(probe.detail, detail);
            assert_eq!(probe.open, open);
            assert_eq!(probe.integrity_read, read);
            assert_eq!(probe.integrity, category);
            assert_eq!(probe.foreground, foreground);
            assert!(probe.captured);
        }
        clear_pending_seams();
    }

    #[test]
    fn elevated_probe_coarse_seam_reports_honest_skip() {
        clear_pending_seams();
        let me = pager_me();
        // Coarse seam wins over the scripted probe and says so: no implicit
        // elevation claim from a skipped read.
        inject_pending_elev_probe(6101, 42, true, Some(Ok(5000)));
        inject_pending_elevated(Some(true));
        let probe = foreground_elevated_detailed(&me);
        assert!(probe.elevated);
        assert_eq!(probe.detail, "skipped-injected");
        assert_eq!(probe.open, "skipped");
        assert_eq!(probe.integrity, "unknown");
        assert!(!probe.captured);
        inject_pending_elevated(Some(false));
        assert!(!foreground_elevated_detailed(&me).elevated);
        clear_pending_seams();
    }

    /// Pager-only probe table through the production pager classifier: skip
    /// and fail-closed legs match the shared table exactly; only the
    /// read-RID leg differs (above-medium suppresses, medium-or-below
    /// stays visible). Tiling keeps the medium-only table deliberately.
    #[allow(clippy::type_complexity)]
    #[test]
    fn pager_probe_suppresses_only_above_medium() {
        let table: Vec<(
            u64,
            u32,
            bool,
            Option<std::result::Result<u32, ()>>,
            bool,
            &str,
            &str,
            &str,
            &str,
        )> = vec![
            (
                0,
                0,
                false,
                None,
                false,
                "no-foreground",
                "skipped",
                "skipped",
                "unknown",
            ),
            (
                6101, 0, false, None, false, "no-pid", "skipped", "skipped", "unknown",
            ),
            (
                6101,
                5009,
                false,
                None,
                false,
                "own-process",
                "skipped",
                "skipped",
                "unknown",
            ),
            (
                6101,
                42,
                false,
                None,
                true,
                "process-open-failed",
                "open-failed",
                "skipped",
                "unknown",
            ),
            (
                6101,
                42,
                true,
                None,
                true,
                "integrity-read-failed",
                "opened",
                "read-failed",
                "unknown",
            ),
            (
                6101,
                42,
                true,
                Some(Err(())),
                true,
                "integrity-read-failed",
                "opened",
                "read-failed",
                "unknown",
            ),
            // Medium-or-below stays visible: untrusted, low/AppContainer low,
            // gaps below high, medium, medium-plus, and the top of medium.
            (
                6101,
                42,
                true,
                Some(Ok(0)),
                false,
                "medium-or-below",
                "opened",
                "ok",
                "untrusted",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(4096)),
                false,
                "medium-or-below",
                "opened",
                "ok",
                "low",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(5000)),
                false,
                "medium-or-below",
                "opened",
                "ok",
                "low",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(8192)),
                false,
                "medium-or-below",
                "opened",
                "ok",
                "medium",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(8448)),
                false,
                "medium-or-below",
                "opened",
                "ok",
                "medium-plus",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(12287)),
                false,
                "medium-or-below",
                "opened",
                "ok",
                "unknown",
            ),
            // At-or-above HIGH suppresses: high, system, protected, and an
            // above-protected gap (still >= high, honestly unknown level).
            (
                6101,
                42,
                true,
                Some(Ok(12288)),
                true,
                "above-medium",
                "opened",
                "ok",
                "high",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(16384)),
                true,
                "above-medium",
                "opened",
                "ok",
                "system",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(20480)),
                true,
                "above-medium",
                "opened",
                "ok",
                "protected",
            ),
            (
                6101,
                42,
                true,
                Some(Ok(25000)),
                true,
                "above-medium",
                "opened",
                "ok",
                "unknown",
            ),
        ];
        let me = pager_me();
        for (foreground, pid, open_ok, integrity, elevated, detail, open, read, category) in table {
            clear_pending_seams();
            inject_pending_elev_probe(foreground, pid, open_ok, integrity);
            let mut cache = PagerElevationCache::default();
            let probe = foreground_pager_elevated_detailed(&me, &mut cache);
            assert_eq!(
                probe.elevated, elevated,
                "pager bool for {detail} {category}"
            );
            assert_eq!(
                foreground_pager_elevated(&me, &mut cache),
                elevated,
                "pager wrapper bool for {detail}"
            );
            assert_eq!(probe.detail, detail);
            assert_eq!(probe.open, open);
            assert_eq!(probe.integrity_read, read);
            assert_eq!(probe.integrity, category);
            assert_eq!(probe.foreground, foreground);
            assert!(probe.captured);
        }
        clear_pending_seams();
        // Shared tiling gate deliberately stays medium-only: low still
        // elevates there while the pager stays visible.
        clear_pending_seams();
        inject_pending_elev_probe(6101, 42, true, Some(Ok(5000)));
        assert!(foreground_elevated_detailed(&pager_me()).elevated);
        assert!(
            !foreground_pager_elevated_detailed(&pager_me(), &mut PagerElevationCache::default())
                .elevated
        );
        clear_pending_seams();
    }

    #[test]
    fn fg_surface_labels_are_bounded_and_honest() {
        assert_eq!(pager_fg_surface(None, false), "class-unreadable");
        assert_eq!(
            pager_fg_surface(Some("Progman"), false),
            "known-shell-class"
        );
        assert_eq!(
            pager_fg_surface(Some("WorkerW"), false),
            "known-shell-class"
        );
        assert_eq!(
            pager_fg_surface(Some("Shell_TrayWnd"), false),
            "known-shell-class"
        );
        assert_eq!(
            pager_fg_surface(Some("Shell_SecondaryTrayWnd"), false),
            "known-shell-class"
        );
        assert_eq!(
            pager_fg_surface(Some("DV2ControlHost"), false),
            "known-shell-class"
        );
        assert_eq!(
            pager_fg_surface(Some("MSCTFIME UI"), false),
            "known-shell-class"
        );
        assert_eq!(
            pager_fg_surface(Some("Windows.UI.Core.CoreWindow"), false),
            "possible-shell-surface-heuristic"
        );
        assert_eq!(
            pager_fg_surface(Some("XamlExplorerHostIslandWindow"), false),
            "possible-shell-surface-heuristic"
        );
        assert_eq!(
            pager_fg_surface(Some("MultitaskingViewFrame"), false),
            "possible-shell-surface-heuristic"
        );
        assert_eq!(pager_fg_surface(Some("Notepad"), false), "ordinary");
        assert_eq!(pager_fg_surface(Some("Notepad"), true), "desktop-handle");
        assert_eq!(pager_fg_surface(None, true), "desktop-handle");
    }

    fn suppress_diag_rig() -> (
        super::TileLoop,
        crate::model::ProcessIdentity,
        Vec<tiler_core::geometry::Rect>,
    ) {
        clear_pending_seams();
        let state = test_state();
        let me = pager_me();
        (state, me, vec![pager_full()])
    }

    #[test]
    fn suppress_facts_shape_and_privacy() {
        let (mut state, me, fulls) = suppress_diag_rig();
        // Open cover gate, scripted above-medium ordinary foreground.
        inject_pending_suspend(Some(false));
        inject_pending_elev_probe(6101, 42, true, Some(Ok(12288)));
        inject_pending_fg_class(6101, Some("Notepad".to_owned()));
        let facts = pager_suppress_facts(&mut state, &me, &fulls, true, false);
        assert_eq!(facts.reason, Some("elevated-foreground"));
        assert!(facts.elevated);
        assert!(!facts.suspended);
        assert_eq!(facts.elev_detail, "above-medium");
        assert_eq!(facts.elev_open, "opened");
        assert_eq!(facts.elev_integrity_read, "ok");
        assert_eq!(facts.elev_integrity, "high");
        assert_eq!(facts.cover, "none");
        assert_eq!(facts.elev_class, "Notepad");
        assert_eq!(facts.elev_surface, "ordinary");
        // Cover side was seam-short-circuited: honest skip, no invented class.
        assert_eq!(facts.cover_class, "unknown");
        assert_eq!(facts.cover_surface, "skipped");
        // Sequential captures, never an atomic snapshot: no coherency claim.
        assert!(!facts.handles_match);
        let mut line =
            serde_json::json!({"event": "pager-suppress", "outcome": "elevated-foreground"});
        pager_suppress_diag(&mut line, &facts);
        assert_eq!(line["outcome"], "elevated-foreground");
        assert_eq!(line["fg_class"], "Notepad");
        assert_eq!(line["fg_surface"], "ordinary");
        assert_eq!(line["elev_integrity"], "high");
        assert_eq!(line["cover"], "none");
        // Privacy: no paths, handles, PIDs, titles, or error strings.
        let rendered = serde_json::to_string(&line).expect("render");
        assert!(!rendered.contains('\\'), "no paths: {rendered}");
        assert!(!rendered.contains("6101"), "no HWNDs: {rendered}");
        assert!(!rendered.contains("5009"), "no PIDs: {rendered}");
        assert!(!rendered.contains("error"), "no error strings: {rendered}");
        clear_pending_seams();
    }

    #[test]
    fn suppress_facts_low_and_medium_stay_visible() {
        // Low (including AppContainer low), untrusted, medium, and
        // medium-plus foregrounds must not suppress the pager: only
        // at-or-above HIGH suppresses, with fail-closed open/read legs
        // unchanged.
        for rid in [0u32, 4096, 5000, 8192, 8448, 12287] {
            let (mut state, me, fulls) = suppress_diag_rig();
            inject_pending_suspend(Some(false));
            inject_pending_elev_probe(6101, 42, true, Some(Ok(rid)));
            inject_pending_fg_class(6101, Some("Notepad".to_owned()));
            let facts = pager_suppress_facts(&mut state, &me, &fulls, true, false);
            assert_eq!(facts.reason, None, "RID {rid} must stay visible");
            assert!(!facts.elevated, "RID {rid} must not elevate the pager");
            assert_eq!(facts.elev_detail, "medium-or-below");
            clear_pending_seams();
        }
        // At-or-above HIGH suppresses, with fail-closed legs unchanged.
        for rid in [12288u32, 16384, 20480] {
            let (mut state, me, fulls) = suppress_diag_rig();
            inject_pending_suspend(Some(false));
            inject_pending_elev_probe(6101, 42, true, Some(Ok(rid)));
            inject_pending_fg_class(6101, Some("Notepad".to_owned()));
            let facts = pager_suppress_facts(&mut state, &me, &fulls, true, false);
            assert_eq!(
                facts.reason,
                Some("elevated-foreground"),
                "RID {rid} must suppress"
            );
            assert!(facts.elevated);
            assert_eq!(facts.elev_detail, "above-medium");
            clear_pending_seams();
        }
        // Open/read failures still fail closed.
        for (open_ok, integrity) in [(false, None), (true, None), (true, Some(Err(())))] {
            let (mut state, me, fulls) = suppress_diag_rig();
            inject_pending_suspend(Some(false));
            inject_pending_elev_probe(6101, 42, open_ok, integrity);
            inject_pending_fg_class(6101, Some("Notepad".to_owned()));
            let facts = pager_suppress_facts(&mut state, &me, &fulls, true, false);
            assert_eq!(
                facts.reason,
                Some("elevated-foreground"),
                "fail-closed leg must suppress"
            );
            assert!(facts.elevated);
            clear_pending_seams();
        }
    }

    #[test]
    fn suppress_facts_report_honest_skips() {
        let (mut state, me, fulls) = suppress_diag_rig();
        inject_pending_suspend(Some(true));
        inject_pending_elevated(Some(true));
        let facts = pager_suppress_facts(&mut state, &me, &fulls, true, false);
        // Fullscreen suspend outranks elevation in the preserved order, and
        // the elevation probe is never reached on this turn.
        assert_eq!(facts.reason, Some("suspended-fullscreen"));
        assert!(facts.suspended);
        assert_eq!(facts.elev_detail, "skipped-suspended");
        assert_eq!(facts.elev_class, "unknown");
        assert_eq!(facts.elev_surface, "skipped");
        assert_eq!(facts.cover_surface, "skipped");
        assert!(!facts.handles_match);
        clear_pending_seams();
    }

    fn quiet_pulses() -> super::PagerSyncPulses {
        super::PagerSyncPulses {
            enabled: true,
            suspended: false,
            suppressed: false,
            fact_deficient: false,
            native_dirty: false,
            taskbar_dirty: false,
            topology_due: false,
            gate_dirty: false,
            present_dirty: false,
            rev_changed: false,
            click_pending: false,
            icons_pending: false,
            maintenance_due: false,
            overlay_retry_due: false,
            icon_retry_due: false,
        }
    }

    #[test]
    fn sync_due_reads_native_and_gate_only_on_their_own_edges() {
        use super::{PagerSyncDue, PagerSyncPulses, pager_sync_due};

        assert_eq!(pager_sync_due(quiet_pulses()), PagerSyncDue::default());

        // Native facts refresh alone never forces a relayout.
        for dirty in [
            PagerSyncPulses {
                native_dirty: true,
                ..quiet_pulses()
            },
            PagerSyncPulses {
                taskbar_dirty: true,
                ..quiet_pulses()
            },
            PagerSyncPulses {
                topology_due: true,
                ..quiet_pulses()
            },
        ] {
            let due = pager_sync_due(dirty);
            assert!(due.native, "dirty native edge must refresh: {dirty:?}");
            assert!(!due.gate && !due.present, "facts alone must not repaint");
        }
        // A gate edge alone evaluates the gate but does not repaint.
        let gate = pager_sync_due(PagerSyncPulses {
            gate_dirty: true,
            ..quiet_pulses()
        });
        assert!(gate.gate && !gate.native && !gate.present);
        // Content/completion pulses repaint without any native read.
        for present in [
            PagerSyncPulses {
                rev_changed: true,
                ..quiet_pulses()
            },
            PagerSyncPulses {
                present_dirty: true,
                ..quiet_pulses()
            },
            PagerSyncPulses {
                icons_pending: true,
                ..quiet_pulses()
            },
            PagerSyncPulses {
                maintenance_due: true,
                ..quiet_pulses()
            },
        ] {
            let due = pager_sync_due(present);
            assert!(due.present && !due.native && !due.gate);
        }
        // Safety verdicts never read or paint. A suspend transition still
        // consumes its gate edge to hide the strips from the known verdict.
        let parked = pager_sync_due(PagerSyncPulses {
            suspended: true,
            native_dirty: true,
            present_dirty: true,
            ..quiet_pulses()
        });
        assert_eq!(parked, PagerSyncDue::default());
        let parked_gate = pager_sync_due(PagerSyncPulses {
            suspended: true,
            gate_dirty: true,
            ..quiet_pulses()
        });
        assert!(parked_gate.gate && !parked_gate.native && !parked_gate.present);
        let disabled = pager_sync_due(PagerSyncPulses {
            enabled: false,
            native_dirty: true,
            present_dirty: true,
            gate_dirty: true,
            ..quiet_pulses()
        });
        assert!(disabled.gate && !disabled.native && !disabled.present);
        let elevated = pager_sync_due(PagerSyncPulses {
            suppressed: true,
            native_dirty: true,
            present_dirty: true,
            ..quiet_pulses()
        });
        assert_eq!(elevated, PagerSyncDue::default());
    }

    #[test]
    fn unknown_facts_suppression_retries_native_recovery_without_spinning() {
        use super::{PagerSyncPulses, pager_sync_due};

        // Late Explorer: TaskbarCreated sets the taskbar dirty edge. While
        // `unknown-facts` suppressed, that edge must still reach the native
        // primary read (the only way the missing fact can be recovered).
        let rediscovered = pager_sync_due(PagerSyncPulses {
            suppressed: true,
            fact_deficient: true,
            taskbar_dirty: true,
            ..quiet_pulses()
        });
        assert!(
            rediscovered.native,
            "a missing primary fact must be refreshable while unknown-facts"
        );
        assert!(
            !rediscovered.present,
            "nothing presents before the gate re-proves"
        );
        // A foreground/gate edge also proves the missing fact re-check worth
        // one bounded read; unrelated presentation/icon pulses must not.
        let gate_recovery = pager_sync_due(PagerSyncPulses {
            suppressed: true,
            fact_deficient: true,
            gate_dirty: true,
            ..quiet_pulses()
        });
        assert!(gate_recovery.native && gate_recovery.gate && !gate_recovery.present);
        let unrelated = pager_sync_due(PagerSyncPulses {
            suppressed: true,
            fact_deficient: true,
            present_dirty: true,
            icons_pending: true,
            maintenance_due: true,
            overlay_retry_due: true,
            icon_retry_due: true,
            ..quiet_pulses()
        });
        assert!(!unrelated.native && !unrelated.gate && !unrelated.present);
        // A safety suppression keeps native reads blocked even when dirty.
        let safety = pager_sync_due(PagerSyncPulses {
            suppressed: true,
            fact_deficient: false,
            taskbar_dirty: true,
            ..quiet_pulses()
        });
        assert!(!safety.native && !safety.present);
    }

    #[test]
    fn stale_revision_with_absent_overlays_waits_for_the_creation_retry() {
        let mut state = test_state();
        let now = std::time::Instant::now();
        // No applied reply: a remembered revision is permanently stale, so
        // only the retry gate can keep the owner out of a zero-timeout spin.
        state.pager_suppress_last = None;
        state.pager_overlays = None;
        state.pager_native_dirty = false;
        state.pager_taskbar_dirty = false;
        state.pager_gate_dirty = false;
        state.pager_present_dirty = false;
        state.pager_areas_fp = super::areas_fingerprint(&[]);
        state.pager_presented_rev = Some(7);
        state.pager_retry_at = Some(now + std::time::Duration::from_secs(5));
        assert!(
            !super::pager_sync_pending(&state, &[], now),
            "a scheduled creation retry must hold the wait, not stage a turn"
        );
        state.pager_retry_at = Some(now);
        assert!(
            super::pager_sync_pending(&state, &[], now),
            "a due creation retry must stage the attempt"
        );
    }

    #[test]
    fn observation_pass_sweeps_exited_observed_processes() {
        use super::observe::{
            cached_observed_pids, clear_observed_process_cache, inject_observed_process,
            inject_observed_window_pid, window_identity,
        };
        let (mut state, me, fulls) = suppress_diag_rig();
        clear_observed_process_cache();
        inject_observed_window_pid(0x77, 6161);
        let pin = inject_observed_process(
            6161,
            crate::model::ProcessIdentity {
                pid: 6161,
                process_creation: "sweep-pass".to_owned(),
                user_sid: me.user_sid.clone(),
                session_id: me.session_id,
                exe_path: "C:\\sweep.exe".to_owned(),
            },
            true,
            Ok(0x2000),
        );
        assert!(window_identity(0x77usize as *mut core::ffi::c_void, 0x77, &me).is_some());
        assert_eq!(cached_observed_pids(), vec![6161]);
        pin.kill();
        inject_pending_observe(Vec::new(), Vec::new(), false);
        let mut skipped = Vec::new();
        let mut retained = Vec::new();
        assert!(
            state
                .observe(&me, &fulls, &mut skipped, &mut retained)
                .is_some()
        );
        assert!(
            cached_observed_pids().is_empty(),
            "the observation pass must evict exited process pins"
        );
        clear_observed_process_cache();
        clear_pending_seams();
    }

    /// Log-file rig for the `pager-gate` transition path: the production
    /// `pager_suppress_facts` + `emit_pager_gate` pair writes real lines, so
    /// these tests prove what the operator actually sees. Fully offline via
    /// scripted native inputs; no desktop reads. The per-process atomic
    /// counter keeps parallel tests on coarse Windows clocks from sharing
    /// one `run.log`.
    fn gate_log_rig() -> (
        super::TileLoop,
        crate::model::ProcessIdentity,
        Vec<tiler_core::geometry::Rect>,
        std::path::PathBuf,
    ) {
        static GATE_LOG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        clear_pending_seams();
        let mut state = test_state();
        let seq = GATE_LOG_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tiler-gate-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            seq
        ));
        std::fs::create_dir_all(&dir).expect("gate log dir");
        let log = dir.join("run.log");
        state.log_path = crate::owner_log::OwnerLog::proof_at(&log);
        (state, pager_me(), vec![pager_full()], log)
    }

    fn gate_lines(log: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Shut the async proof writer down so the file is fully flushed,
    /// read it, then reopen the same log in append mode so later emits
    /// in this test still land.
    fn gate_lines_synced(
        owner: &mut crate::owner_log::OwnerLog,
        dir: &std::path::Path,
        log: &std::path::Path,
    ) -> Vec<String> {
        owner.shutdown();
        let lines = gate_lines(log);
        *owner =
            crate::owner_log::OwnerLog::open_in_append(tiler_log::Level::Debug, dir, Some(log))
                .expect("append owner");
        lines
    }

    fn emit_gate(
        state: &mut super::TileLoop,
        me: &crate::model::ProcessIdentity,
        fulls: &[tiler_core::geometry::Rect],
        enabled: bool,
        unknown: bool,
    ) {
        let facts = pager_suppress_facts(state, me, fulls, enabled, unknown);
        let log_path = state.log_path.clone();
        emit_pager_gate(state, &facts, &log_path);
    }

    #[test]
    fn gate_logs_initial_allowed_baseline_and_stays_silent_on_repeat() {
        let (mut state, me, fulls, log) = gate_log_rig();
        assert_eq!(state.pager_gate_last, None);
        inject_pending_suspend(Some(false));
        inject_pending_elev_probe(6101, 42, true, Some(Ok(8192)));
        inject_pending_fg_class(6101, Some("Notepad".to_owned()));
        emit_gate(&mut state, &me, &fulls, true, false);
        emit_gate(&mut state, &me, &fulls, true, false);
        state.log_path.shutdown();
        let lines = gate_lines(&log);
        assert_eq!(lines.len(), 1, "the baseline logs once: {lines:?}");
        assert!(
            lines[0].contains("\"event\":\"pager-gate\""),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains("\"outcome\":\"allowed\""), "{}", lines[0]);
        assert!(
            lines[0].contains("\"fg_surface\":\"ordinary\""),
            "{}",
            lines[0]
        );
        assert!(
            lines[0].contains("\"elev_integrity\":\"medium\""),
            "{}",
            lines[0]
        );
        clear_pending_seams();
    }

    #[test]
    fn gate_logs_allowed_to_allowed_surface_change() {
        let (mut state, me, fulls, log) = gate_log_rig();
        inject_pending_suspend(Some(false));
        inject_pending_elev_probe(6101, 42, true, Some(Ok(8192)));
        inject_pending_fg_class(6101, Some("Notepad".to_owned()));
        emit_gate(&mut state, &me, &fulls, true, false);
        // Same passing gate, new foreground surface: still `allowed`, but a
        // second line so the desktop-vs-shell transition is observable.
        inject_pending_fg_class(6101, Some("Progman".to_owned()));
        emit_gate(&mut state, &me, &fulls, true, false);
        state.log_path.shutdown();
        let lines = gate_lines(&log);
        assert_eq!(lines.len(), 2, "surface change re-logs: {lines:?}");
        assert!(lines[1].contains("\"outcome\":\"allowed\""), "{}", lines[1]);
        assert!(
            lines[1].contains("\"fg_surface\":\"known-shell-class\""),
            "{}",
            lines[1]
        );
        clear_pending_seams();
    }

    #[test]
    fn gate_logs_failed_open_to_failed_integrity_under_same_suppression() {
        let (mut state, me, fulls, log) = gate_log_rig();
        inject_pending_suspend(Some(false));
        inject_pending_fg_class(6101, Some("Notepad".to_owned()));
        inject_pending_elev_probe(6101, 42, false, None);
        emit_gate(&mut state, &me, &fulls, true, false);
        inject_pending_elev_probe(6101, 42, true, None);
        emit_gate(&mut state, &me, &fulls, true, false);
        emit_gate(&mut state, &me, &fulls, true, false);
        state.log_path.shutdown();
        let lines = gate_lines(&log);
        assert_eq!(lines.len(), 2, "sub-outcome change re-logs: {lines:?}");
        for line in &lines {
            assert!(
                line.contains("\"outcome\":\"elevated-foreground\""),
                "{line}"
            );
        }
        assert!(
            lines[0].contains("\"elev_detail\":\"process-open-failed\""),
            "{}",
            lines[0]
        );
        assert!(
            lines[1].contains("\"elev_detail\":\"integrity-read-failed\""),
            "{}",
            lines[1]
        );
        clear_pending_seams();
    }

    #[test]
    fn gate_logs_recovery() {
        let (mut state, me, fulls, log) = gate_log_rig();
        inject_pending_suspend(Some(false));
        inject_pending_fg_class(6101, Some("Notepad".to_owned()));
        inject_pending_elev_probe(6101, 42, true, Some(Ok(12288)));
        emit_gate(&mut state, &me, &fulls, true, false);
        // Foreground back to medium: recovery logs `allowed`.
        inject_pending_elev_probe(6101, 42, true, Some(Ok(8192)));
        emit_gate(&mut state, &me, &fulls, true, false);
        state.log_path.shutdown();
        let lines = gate_lines(&log);
        assert_eq!(lines.len(), 2, "recovery logs: {lines:?}");
        assert!(
            lines[0].contains("\"outcome\":\"elevated-foreground\""),
            "{}",
            lines[0]
        );
        assert!(
            lines[0].contains("\"elev_integrity\":\"high\""),
            "{}",
            lines[0]
        );
        assert!(lines[1].contains("\"outcome\":\"allowed\""), "{}", lines[1]);
        clear_pending_seams();
    }

    #[test]
    fn suppress_state_keeps_exact_prior_semantics() {
        let (mut state, _, _, _) = gate_log_rig();
        // Suppression stores the reason string only.
        assert!(note_pager_suppress(
            &mut state.pager_suppress_last,
            Some("elevated-foreground")
        ));
        assert_eq!(
            state.pager_suppress_last.as_deref(),
            Some("elevated-foreground")
        );
        assert!(!state.pager_suppress_last.is_none());
        // Identical repeat stays silent.
        assert!(!note_pager_suppress(
            &mut state.pager_suppress_last,
            Some("elevated-foreground")
        ));
        // Changed reason re-logs.
        assert!(note_pager_suppress(
            &mut state.pager_suppress_last,
            Some("suspended-fullscreen")
        ));
        // The legacy stale-facts marker never equals a reason.
        state.pager_suppress_last = Some("stale-facts".to_owned());
        assert!(note_pager_suppress(
            &mut state.pager_suppress_last,
            Some("elevated-foreground")
        ));
        assert_eq!(
            state.pager_suppress_last.as_deref(),
            Some("elevated-foreground")
        );
        // Recovery clears, and the scheduler predicate sees showing.
        assert!(note_pager_suppress(&mut state.pager_suppress_last, None));
        assert_eq!(state.pager_suppress_last, None);
        assert!(state.pager_suppress_last.is_none());
        assert!(!note_pager_suppress(&mut state.pager_suppress_last, None));
        // The compatibility state never carries a diagnostic signature.
        assert_eq!(state.pager_gate_last, None);
        clear_pending_seams();
    }

    #[test]
    fn changed_elev_suboutcome_relogs_under_same_suppression() {
        let (mut state, me, fulls) = suppress_diag_rig();
        inject_pending_suspend(Some(false));
        inject_pending_fg_class(6101, Some("Notepad".to_owned()));
        inject_pending_elev_probe(6101, 42, false, None);
        let first = pager_suppress_facts(&mut state, &me, &fulls, true, false);
        assert_eq!(first.reason, Some("elevated-foreground"));
        assert_eq!(first.elev_detail, "process-open-failed");
        let first_sig = pager_suppress_signature(&first);
        // The open now succeeds but the integrity read fails: identical
        // high-level suppression, changed sub-outcomes.
        inject_pending_elev_probe(6101, 42, true, None);
        let second = pager_suppress_facts(&mut state, &me, &fulls, true, false);
        assert_eq!(second.reason, Some("elevated-foreground"));
        assert_eq!(second.elev_detail, "integrity-read-failed");
        assert_ne!(pager_suppress_signature(&second), first_sig);
        // An identical repeat emits nothing.
        let repeat = pager_suppress_facts(&mut state, &me, &fulls, true, false);
        assert_eq!(
            pager_suppress_signature(&repeat),
            pager_suppress_signature(&second)
        );
        clear_pending_seams();
    }

    /// Pager-cell select through the production adapter lane with an explicit
    /// drawn presentation revision (the exact one the strip painted).
    fn pager_select_with_rev(
        state: &mut super::TileLoop,
        me: &crate::model::ProcessIdentity,
        store: &crate::storage::LedgerStore,
        dir: &std::path::Path,
        output: &str,
        target: &str,
        render_rev: Option<u64>,
    ) -> super::super::SelectEffect {
        let areas = vec![super::MonitorArea {
            device: output.to_owned(),
            work: pager_full(),
            full: pager_full(),
            dpi: 96,
        }];
        let fulls = vec![pager_full()];
        let setup = frame_of_focus();
        let mut observed = vec![
            live_observed_hwnd(911, 7, "creation-fa", setup),
            live_observed_hwnd(912, 7, "creation-fb", setup),
        ];
        let ctx = super::ActionCtx {
            correlation: "pager-render-rev-test".to_owned(),
            tick: state.tick,
            queued_at: std::time::Instant::now(),
            start: std::time::Instant::now(),
        };
        let effect = super::super::workspace_do_select(
            state,
            me,
            store,
            dir,
            &fulls,
            &areas,
            &mut observed,
            &[],
            output,
            target,
            render_rev,
            &ctx,
        );
        inject_pending_observe(Vec::new(), Vec::new(), false);
        effect
    }

    #[test]
    fn stale_drawn_revision_reports_core_refusal_and_exact_revision_applies() {
        let (mut state, me, store, dir, output, _key_a, _key_b) = focus_rig();
        let seed_reply = state.world.last_reply().expect("seed reply").clone();
        let out_token = state.output_token(&output);
        let current = state
            .world
            .engine()
            .logical_view(&out_token)
            .expect("seeded view");
        let target = state
            .world
            .engine()
            .logical_ring(&out_token)
            .into_iter()
            .find(|id| id != &current)
            .expect("second logical workspace");
        let rev = seed_reply.presentation.rev;
        // A drawn revision newer than the latest published presentation is
        // stale: the core refuses, the adapter reports the fixed token, and
        // the view does not move.
        let refused = pager_select_with_rev(
            &mut state,
            &me,
            &store,
            &dir,
            &output,
            &target,
            Some(u64::MAX),
        );
        assert_eq!(refused.outcome, "stale-render-target");
        assert_eq!(
            state.world.engine().logical_view(&out_token).as_deref(),
            Some(current.as_str())
        );
        // The revision actually painted (the exact applied reply's) passes
        // the core gate and the select reports success.
        let applied =
            pager_select_with_rev(&mut state, &me, &store, &dir, &output, &target, Some(rev));
        assert_eq!(applied.outcome, "ok");
    }
}
