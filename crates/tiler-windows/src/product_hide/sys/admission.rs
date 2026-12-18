#![forbid(unsafe_code)]
use super::*;

/// Typed admission read for one hide candidate. Every gate is a typed
/// variant: no error-string matching selects security outcomes.
/// `Admissible` passes the full strict gates (visible, unclaimed, not
/// zoomed/captionless/iconic); `Retained` passes every ownership gate but
/// is minimized, maximized, or captionless-fullscreen, so only an exact
/// already-eligible member may hide it. Recovery stays identity-only.
#[derive(Debug)]
pub enum CandidateStatus {
    Admissible(ProductSnapshot),
    Retained(ProductSnapshot),
    Absent,
    Uncertain,
    Refused(&'static str),
}

/// Typed failure of managed admission. The caller maps variants to its
/// closed outcome vocabulary; strings never select the outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedAdmitError {
    Absent,
    Uncertain,
    WrongIdentity,
    Refused(&'static str),
}

/// Classify one hide candidate with typed gates: live HWND, live PID,
/// full process identity, same SID/session, medium integrity,
/// shell/parented/owned/tool/topmost/no-activate/dialog exclusions,
/// unclaimed nonce, visibility. Geometry gates (`IsZoomed`, captionless,
/// iconic) select `Retained` instead of refusal so retained members stay
/// hideable.
pub fn classify_candidate(hwnd_u64: u64, owner: &ProcessIdentity) -> CandidateStatus {
    classify_candidate_for_hide(hwnd_u64, owner, false)
}

/// Hide-path classification with a narrow project-raised topmost
/// exception: when `allow_project_topmost` is true the live `TOPMOST`
/// band no longer refuses and the remaining identity plus live style
/// gates still apply. The caller authenticates the band via
/// [`crate::product_hide::project_topmost_hide_allowed`] (exact runtime key
/// `Some(false)` plus live band) combined with the fresh full admitted
/// identity and window-lifetime gates in the managed admission below; a
/// marker alone never sets this bit. All other admission paths keep the
/// blanket refusal via [`classify_candidate`].
pub fn classify_candidate_for_hide(
    hwnd_u64: u64,
    owner: &ProcessIdentity,
    allow_project_topmost: bool,
) -> CandidateStatus {
    #[cfg(test)]
    {
        let _ = allow_project_topmost;
        if fake::active(hwnd_u64) {
            // Test-only mirror of the production gates above against the
            // fake: liveness, self-ownership, claim state, and visibility
            // select Admissible/Retained; geometry gates collapse to
            // maximized/iconic (the fake models no styles or owners).
            return fake::with(hwnd_u64, |w| {
                if !w.alive {
                    return CandidateStatus::Absent;
                }
                if w.pid == owner.pid {
                    return CandidateStatus::Refused("self-owned");
                }
                if w.nonce.is_some() {
                    return CandidateStatus::Refused("already-claimed");
                }
                if !w.visible {
                    return CandidateStatus::Refused("not-visible");
                }
                let snap = ProductSnapshot {
                    hwnd: hwnd_u64,
                    pid: w.pid,
                    process: w.process.clone(),
                    nonce: w.nonce.clone(),
                    visible: w.visible,
                    iconic: w.iconic,
                    maximized: w.maximized,
                    class: String::new(),
                };
                if w.maximized || w.iconic {
                    CandidateStatus::Retained(snap)
                } else {
                    CandidateStatus::Admissible(snap)
                }
            })
            .unwrap_or(CandidateStatus::Absent);
        }
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    };
    if hwnd_u64 == 0 {
        return CandidateStatus::Absent;
    }
    if !crate::ffi::is_window(hwnd_u64) {
        return CandidateStatus::Absent;
    }
    let pid = crate::ffi::window_pid(hwnd_u64);
    if pid == 0 {
        return CandidateStatus::Absent;
    }
    if pid == owner.pid {
        return CandidateStatus::Refused("self-owned");
    }
    let held = match HeldProcess::open(pid) {
        Ok(h) => h,
        Err(IdentityError::Absent) => return CandidateStatus::Absent,
        Err(_) => return CandidateStatus::Uncertain,
    };
    let ident = match held.identity() {
        Ok(id) => id,
        Err(IdentityError::Absent) => return CandidateStatus::Absent,
        Err(_) => return CandidateStatus::Uncertain,
    };
    if ident.pid != pid {
        return CandidateStatus::Absent;
    }
    if ident.user_sid != owner.user_sid || ident.session_id != owner.session_id {
        return CandidateStatus::Refused("sid-session");
    }
    let rid = match held.integrity() {
        Ok(r) => r,
        Err(IdentityError::Absent) => return CandidateStatus::Absent,
        Err(_) => return CandidateStatus::Uncertain,
    };
    if !is_medium_rid(rid) {
        return CandidateStatus::Refused("integrity");
    }
    let class = crate::ffi::class_name(hwnd_u64);
    if super::shell_class_excluded(&class) {
        return CandidateStatus::Refused("shell");
    }
    if crate::ffi::parent_of(hwnd_u64) != 0 {
        return CandidateStatus::Refused("parented");
    }
    if crate::ffi::owner_of(hwnd_u64) != 0 {
        return CandidateStatus::Refused("owned-dialog");
    }
    let Some(ex) = crate::ffi::window_exstyle_checked(hwnd_u64) else {
        return CandidateStatus::Uncertain;
    };
    if ex & WS_EX_TOOLWINDOW != 0 {
        return CandidateStatus::Refused("tool");
    }
    if ex & WS_EX_TOPMOST != 0 && !allow_project_topmost {
        return CandidateStatus::Refused("topmost");
    }
    if ex & WS_EX_NOACTIVATE != 0 {
        return CandidateStatus::Refused("no-activate");
    }
    // Own Settings is an ordinary slotless member (never a dialog);
    // generic unowned `#32770` dialogs still refuse. Owned windows
    // already refused above, so `owned` reads false here.
    if crate::tiling::workspace_dialog_refuses(&class, false, &ident.exe_path, &owner.exe_path) {
        return CandidateStatus::Refused("dialog");
    }
    let Ok(nonce) = get_nonce(hwnd_u64) else {
        return CandidateStatus::Uncertain;
    };
    if nonce.is_some() {
        return CandidateStatus::Refused("already-claimed");
    }
    let visible = crate::ffi::is_visible(hwnd_u64);
    if !visible {
        return CandidateStatus::Refused("not-visible");
    }
    let snap = ProductSnapshot {
        hwnd: hwnd_u64,
        pid,
        process: ident,
        nonce,
        visible,
        iconic: crate::ffi::is_iconic(hwnd_u64),
        maximized: crate::ffi::is_zoomed(hwnd_u64),
        class,
    };
    if crate::ffi::is_zoomed(hwnd_u64) {
        return CandidateStatus::Retained(snap);
    }
    let style = crate::ffi::window_style(hwnd_u64);
    if style & WS_CAPTION == 0 {
        return CandidateStatus::Retained(snap);
    }
    if snap.iconic {
        return CandidateStatus::Retained(snap);
    }
    CandidateStatus::Admissible(snap)
}

/// Managed-workspace admission bound to the stored full member identity
/// plus the stored visible-membership lifetime tag. The live window must
/// equal the stored [`ProcessIdentity`] exactly and still carry the exact
/// member tag (recycled HWNDs refuse as `WrongIdentity` with no writes,
/// including same-process reuse where PID/creation still agree); retained
/// geometry states hide through the managed path. The tag is rechecked
/// after the nonce install so a reuse landing between admission and the
/// install still refuses. Every outcome is typed.
pub fn admit_managed_claim(
    hwnd_u64: u64,
    owner: &ProcessIdentity,
    expected: &ProcessIdentity,
    member_tag: &str,
) -> std::result::Result<WindowIdentity, ManagedAdmitError> {
    admit_managed_claim_for_hide(hwnd_u64, owner, expected, member_tag, false)
}

/// Managed-workspace hide admission with the narrow project-raised
/// topmost exception. When `allow_project_topmost` is true the live
/// keep-above band stays set through admission and the native hide: the
/// band is never cleared merely to hide. Identity, lifetime, style,
/// nonce, and journal gates are otherwise identical; the hide effect
/// itself still verifies claim plus journal before acting with
/// independent recovery via [`hide_managed_claim`]. No ledger changes.
pub fn admit_managed_claim_for_hide(
    hwnd_u64: u64,
    owner: &ProcessIdentity,
    expected: &ProcessIdentity,
    member_tag: &str,
    allow_project_topmost: bool,
) -> std::result::Result<WindowIdentity, ManagedAdmitError> {
    use ManagedAdmitError::{Absent, Refused, Uncertain, WrongIdentity};
    if !crate::native_guards::visible_lifetime_ok(member_tag, read_member_tag(hwnd_u64).as_deref())
    {
        return Err(WrongIdentity);
    }
    let snap = match classify_candidate_for_hide(hwnd_u64, owner, allow_project_topmost) {
        CandidateStatus::Admissible(snap) | CandidateStatus::Retained(snap) => snap,
        CandidateStatus::Absent => return Err(Absent),
        CandidateStatus::Uncertain => return Err(Uncertain),
        CandidateStatus::Refused(code) => return Err(Refused(code)),
    };
    if snap.process != *expected || snap.pid != expected.pid {
        return Err(WrongIdentity);
    }
    if hold_target_verified(snap.pid, &snap.process).is_err() {
        return Err(WrongIdentity);
    }
    let Ok(tag) = install_nonce(hwnd_u64, owner.pid) else {
        return Err(Uncertain);
    };
    let readback_ok = match query_recovery(hwnd_u64, owner) {
        Ok(back) => {
            back.pid == snap.pid
                && back.process == snap.process
                && back.nonce.as_deref() == Some(tag.as_str())
                && back.visible == snap.visible
        }
        Err(_) => false,
    };
    if !readback_ok || !pid_current(hwnd_u64, snap.pid) {
        let _ = remove_nonce_checked(hwnd_u64, &tag, &snap.process, owner);
        return Err(Uncertain);
    }
    if !crate::native_guards::visible_lifetime_ok(member_tag, read_member_tag(hwnd_u64).as_deref())
    {
        let _ = remove_nonce_checked(hwnd_u64, &tag, &snap.process, owner);
        return Err(WrongIdentity);
    }
    Ok(crate::model::WindowIdentity {
        hwnd: hwnd_u64,
        process: snap.process,
        tag,
        kind: WindowClaimKind::Product,
        show: WindowShowState {
            minimized: snap.iconic,
            maximized: snap.maximized,
        },
        hide_uncertain: false,
    })
}
