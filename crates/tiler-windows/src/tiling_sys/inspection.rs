#![forbid(unsafe_code)]
use super::*;

/// Enumerate direct child windows of one parent. `None` on API failure.
fn enumerate_child_windows(parent: HWND) -> Option<Vec<isize>> {
    crate::ffi::enumerate_child_windows(parent as usize as u64).map(|children| {
        children
            .into_iter()
            .map(|hwnd| hwnd as usize as isize)
            .collect()
    })
}

/// Live executable paths of a top-level window's hosted children: direct
/// children owned by a different process than the top-level window itself.
/// Unreadable children contribute nothing (never a match). Scope
/// classification only: no effects touch child windows. Empty on enumeration
/// failure, which fails closed for listed hosts at the caller's gate.
fn hosted_child_exes(parent: HWND, top_pid: u32) -> Vec<String> {
    let mut out = Vec::new();
    let Some(children) = enumerate_child_windows(parent) else {
        return out;
    };
    for raw in children {
        let pid = crate::ffi::window_pid(raw as usize as u64);
        if pid == 0 || pid == top_pid {
            continue;
        }
        let exe = HeldProcess::open(pid)
            .ok()
            .and_then(|held| held.identity().ok())
            .filter(|ident| ident.pid == pid)
            .map(|ident| ident.exe_path);
        if let Some(exe) = exe {
            out.push(exe);
        }
    }
    out
}

/// Fresh hosted-child gate for one top-level window: listed hosts pass only
/// while a live hosted child matches. Short-circuits before enumerating when
/// the top-level executable names no pair. Read-only; the caller selects the
/// refusal outcome.
pub(super) fn hosted_gate_allows(
    top_exe: &str,
    hwnd_u64: u64,
    top_pid: u32,
    pairs: &[ScopeHostChild],
) -> bool {
    if pairs.is_empty() {
        return true;
    }
    if !pairs
        .iter()
        .any(|pair| scope_exe_basename(&pair.host) == scope_exe_basename(top_exe))
    {
        return true;
    }
    let hwnd = hwnd_u64 as isize as HWND;
    hosted_child_allows(top_exe, &hosted_child_exes(hwnd, top_pid), pairs)
}

fn exe_basename(exe_path: &str) -> String {
    exe_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("unknown")
        .to_owned()
}

/// `children` command: read-only child-window report for explicitly listed
/// top-level targets. Each child carries HWND, pid, executable basename,
/// class, and full process identity when readable; never titles. Used to
/// bind hosted app windows (e.g. Calculator under an ApplicationFrameHost
/// root) to their owning process before any capture or mutation.
pub fn cmd_children(options: &ChildrenOptions) -> Result<String> {
    ensure_pm_v2()?;
    let mut windows = Vec::new();
    for hwnd_u64 in &options.hwnds {
        let parent = *hwnd_u64 as isize as HWND;
        let Some(raw_children) = enumerate_child_windows(parent) else {
            return Err(err("error: child enumeration failed"));
        };
        let mut children = Vec::new();
        for raw in raw_children {
            let hwnd = raw as HWND;
            let pid = crate::ffi::window_pid(raw as usize as u64);
            let identity = (pid != 0)
                .then(|| HeldProcess::open(pid).ok())
                .flatten()
                .and_then(|held| held.identity().ok())
                .filter(|ident| ident.pid == pid);
            let (exe, detail) = match identity {
                Some(ident) => (
                    exe_basename(&ident.exe_path),
                    serde_json::json!({
                        "pid": ident.pid,
                        "process_creation": ident.process_creation,
                        "exe_path": ident.exe_path,
                        "user_sid": ident.user_sid,
                        "session_id": ident.session_id,
                    }),
                ),
                None => ("unknown".to_owned(), serde_json::Value::Null),
            };
            children.push(serde_json::json!({
                "hwnd": raw as u64,
                "pid": pid,
                "exe": exe,
                "class": class_of(hwnd),
                "identity": detail,
            }));
        }
        windows.push(serde_json::json!({ "hwnd": *hwnd_u64, "children": children }));
    }
    Ok(serde_json::json!({ "windows": windows }).to_string())
}

fn rect_array(rect: &Rect) -> [i32; 4] {
    [rect.x, rect.y, rect.w, rect.h]
}

pub(super) fn medium_caller() -> Result<ProcessIdentity> {
    let me = crate::native::current_identity().map_err(|e| err(format!("error: identity {e}")))?;
    let rid = crate::native::current_integrity_level()
        .map_err(|e| err(format!("error: integrity {e}")))?;
    if !is_medium_rid(rid) {
        return Err(err(format!("refuse: integrity {rid} is not medium")));
    }
    Ok(me)
}

/// Read-only z-order relation for `border-inspect`: the owned overlay versus
/// the current foreground window in `EnumWindows` top-to-bottom order.
/// `(above, adjacent_below)`. A background owner cannot place its surface
/// above the foreground window, so adjacent-below (directly beneath the
/// target, ring uncovered) is the achievable correct placement. `(None, None)`
/// when either endpoint is gone. No writes.
fn overlay_z_relation(overlay_u64: u64) -> (Option<bool>, Option<bool>) {
    let foreground = crate::ffi::foreground_window();
    if overlay_u64 == 0 || foreground == 0 || overlay_u64 == foreground {
        return (None, None);
    }
    if !crate::ffi::is_window(foreground) || !crate::ffi::is_window(overlay_u64) {
        return (None, None);
    }
    let order = {
        let Some(order) = crate::ffi::enumerate_windows() else {
            return (None, None);
        };
        order
    };
    let mut upper_idx: Option<usize> = None;
    let mut lower_idx: Option<usize> = None;
    for (i, hwnd) in order.iter().enumerate() {
        if *hwnd == overlay_u64 && upper_idx.is_none() {
            upper_idx = Some(i);
        }
        if *hwnd == foreground && lower_idx.is_none() {
            lower_idx = Some(i);
        }
        if upper_idx.is_some() && lower_idx.is_some() {
            break;
        }
    }
    match (upper_idx, lower_idx) {
        (Some(u), Some(l)) if u < l => (Some(true), Some(false)),
        (Some(u), Some(l)) if u == l + 1 => (Some(false), Some(true)),
        (Some(_), Some(_)) => (Some(false), Some(false)),
        _ => (None, None),
    }
}
/// `border-inspect` command: read-only report of the running owner's
/// process-owned overlay window (geometry/visibility only). Binds the exact
/// ledger owner (creation/pid/exe/sid/session) and reports only that owner's
/// overlay class windows: `present` is false when the owner runs with
/// `--no-active-border` or has no eligible target. No titles, no content, no
/// screen capture; the owned-pixel checksum rides the owner's `active-border`
/// log events instead.
pub fn cmd_border_inspect() -> Result<String> {
    inspect_carrier(crate::active_border_sys::OVERLAY_CLASS)
}

/// `underlay-inspect` command: read-only report of the running owner's
/// process-owned group-underlay fill (geometry/visibility only), mirroring
/// `border-inspect`. `present` means a carrier HWND was enumerated for this
/// owner (hidden HWNDs persist: `hide` keeps the window alive for the next
/// group, so `present` stays true with `visible=false` after the first show).
/// It is false when the owner runs with `--no-group-underlay` or before the
/// first show. No titles, no content, no screen capture; the owned-pixel
/// checksum rides the owner's `group-underlay` log events instead.
pub fn cmd_underlay_inspect() -> Result<String> {
    inspect_carrier(crate::active_border_sys::UNDERLAY_CLASS)
}

/// `preview-inspect` command: read-only report of the running owner's
/// process-owned drop-preview fill (geometry/visibility only), mirroring
/// `border-inspect`/`underlay-inspect`. `present` means a carrier HWND was
/// enumerated for this owner (hidden HWNDs persist after the first show).
/// It is false before the first preview sample. No titles, no content, no
/// screen capture; the owned-pixel checksum rides the owner's `drag-preview`
/// log events instead.
pub fn cmd_preview_inspect() -> Result<String> {
    inspect_carrier(crate::active_border_sys::PREVIEW_CLASS)
}

/// Shared read-only carrier inspection for one owned overlay class.
fn inspect_carrier(class: &str) -> Result<String> {
    ensure_pm_v2()?;
    let me = medium_caller()?;
    let dir =
        crate::native::ledger_directory().map_err(|e| err(format!("error: ledger dir: {e}")))?;
    let ledger_text =
        std::fs::read_to_string(dir.join(crate::storage::LEDGER_FILE_NAME)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                err("refuse: no owner running")
            } else {
                err(format!("error: ledger read: {e}"))
            }
        })?;
    let record: crate::model::RecoveryLedger =
        crate::model::parse_ledger(&ledger_text).map_err(|_| err("refuse: corrupt ledger"))?;
    if me.user_sid != record.owner.user_sid || me.session_id != record.owner.session_id {
        return Err(err("refuse: owner mismatch"));
    }
    let exe = crate::native::current_exe_path().map_err(|e| err(format!("error: exe {e}")))?;
    if !exe_paths_equal(&exe, &record.owner.exe_path) {
        return Err(err("refuse: owner mismatch"));
    }
    let held = HeldProcess::open(record.owner.pid).map_err(|e| match e {
        crate::native::IdentityError::Absent => err("refuse: owner not running"),
        other => err(format!("error: owner {other}")),
    })?;
    let live = held.identity().map_err(|e| match e {
        crate::native::IdentityError::Absent => err("refuse: owner not running"),
        other => err(format!("error: owner {other}")),
    })?;
    if live != record.owner || !held.is_alive() {
        return Err(err("refuse: owner not running"));
    }
    let Some(hwnds) = enumerate_hwnds() else {
        return Err(err("error: enumeration failed"));
    };
    let mut overlays = Vec::new();
    for raw in hwnds {
        let hwnd = raw as HWND;
        if class_of(hwnd) != class {
            continue;
        }
        let pid = crate::ffi::window_pid(raw as usize as u64);
        if pid == 0 || pid != record.owner.pid {
            continue;
        }
        let Some(rect) = crate::ffi::window_rect(raw as usize as u64).and_then(rect_from_win)
        else {
            continue;
        };
        let Some(exstyle) = crate::ffi::window_exstyle_checked(raw as usize as u64) else {
            continue;
        };
        let (above_fg, adjacent_fg) = overlay_z_relation(raw as usize as u64);
        overlays.push(serde_json::json!({
            "hwnd": raw as u64,
            "visible": crate::ffi::is_visible(raw as usize as u64),
            "rect": rect_array(&rect),
            "dpi": crate::ffi::dpi_for_window(raw as usize as u64),
            "exstyle": format!("{exstyle:08x}"),
            "topmost": exstyle & WS_EX_TOPMOST != 0,
            "above_foreground": above_fg,
            "adjacent_below_foreground": adjacent_fg,
        }));
    }
    let foreground = crate::ffi::foreground_window();
    Ok(serde_json::json!({
        "present": !overlays.is_empty(),
        "overlays": overlays,
        "foreground": foreground,
    })
    .to_string())
}
