#![forbid(unsafe_code)]
use super::*;

/// Fresh read of the product nonce. `Ok(None)` means verifiably absent: a
/// recycled HWND starts without it.
pub(super) fn get_nonce(hwnd_u64: u64) -> std::result::Result<Option<String>, String> {
    #[cfg(test)]
    {
        if fake::active(hwnd_u64) {
            return Ok(fake::with(hwnd_u64, |w| w.nonce.clone()).flatten());
        }
    }
    match crate::ffi::get_prop(hwnd_u64, PRODUCT_CLAIM_PROP) {
        None => Ok(None),
        Some(token) => {
            let token = token as u64;
            if token == 0 {
                return Ok(None);
            }
            Ok(Some(format!("{token:016x}")))
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProductSnapshot {
    pub hwnd: u64,
    pub pid: u32,
    pub process: ProcessIdentity,
    pub nonce: Option<String>,
    pub visible: bool,
    pub iconic: bool,
    pub maximized: bool,
    pub class: String,
}

/// Recovery read: HWND liveness, live PID, full process identity, nonce,
/// visibility. No admission exclusions: a safely hidden window may change
/// maximized, captionless, topmost, or owned state while hidden, and
/// recovery reveals exact process plus nonce regardless. Unknown identity
/// errors are uncertain, never absent.
pub fn query_recovery(
    hwnd_u64: u64,
    owner: &ProcessIdentity,
) -> std::result::Result<ProductSnapshot, DynError> {
    #[cfg(test)]
    {
        let _ = owner;
        if fake::active(hwnd_u64) {
            return fake::snapshot(hwnd_u64).ok_or_else(|| err("absent: hwnd destroyed"));
        }
    }
    if hwnd_u64 == 0 {
        return Err(err("refuse: zero hwnd"));
    }
    if !crate::ffi::is_window(hwnd_u64) {
        return Err(err("absent: hwnd destroyed"));
    }
    let pid = crate::ffi::window_pid(hwnd_u64);
    if pid == 0 {
        return Err(err("absent: hwnd no pid"));
    }
    let held = match HeldProcess::open(pid) {
        Ok(h) => h,
        Err(IdentityError::Absent) => return Err(err("absent: target pid absent")),
        Err(IdentityError::AccessDenied) => {
            return Err(err("uncertain: target access-denied"));
        }
        Err(e) => return Err(err(format!("error: target owner {e}"))),
    };
    let ident = match held.identity() {
        Ok(id) => id,
        Err(IdentityError::Absent) => return Err(err("absent: target pid absent")),
        Err(IdentityError::AccessDenied) => return Err(err("uncertain: target access-denied")),
        Err(e) => return Err(err(format!("error: target identity {e}"))),
    };
    if ident.pid != pid {
        return Err(err("absent: pid reuse"));
    }
    if ident.user_sid != owner.user_sid || ident.session_id != owner.session_id {
        return Err(err("refuse: sid/session mismatch"));
    }
    let nonce = get_nonce(hwnd_u64).map_err(|e| err(format!("error: nonce read {e}")))?;
    let visible = crate::ffi::is_visible(hwnd_u64);
    let iconic = crate::ffi::is_iconic(hwnd_u64);
    Ok(ProductSnapshot {
        hwnd: hwnd_u64,
        pid,
        process: ident,
        nonce,
        visible,
        iconic,
        maximized: crate::ffi::is_zoomed(hwnd_u64),
        class: String::new(),
    })
}

/// Install a fresh random nonzero window-lifetime nonce, then read it
/// back. Only call for a window admitted for product hiding; the caller
/// commits the returned tag BEFORE hiding.
pub fn install_nonce(hwnd_u64: u64, owner_pid: u32) -> Result<String> {
    #[cfg(test)]
    {
        if fake::active(hwnd_u64) {
            if fake::with(hwnd_u64, |w| w.alive).unwrap_or(false) {
                let tag = generate_claim_tag(owner_pid);
                if valid_claim_tag(&tag) {
                    fake::with_mut(hwnd_u64, |w| w.nonce = Some(tag.clone()));
                    return Ok(tag);
                }
                return Err(err("error: nonce install failed"));
            }
            return Err(err("error: SetProp failed"));
        }
    }
    for _ in 0..4 {
        let tag = generate_claim_tag(owner_pid);
        debug_assert!(valid_claim_tag(&tag));
        let token = u64::from_str_radix(&tag, 16).map_err(|_| err("error: nonce render"))?;
        if token == 0 {
            continue;
        }
        if !crate::ffi::set_prop(hwnd_u64, PRODUCT_CLAIM_PROP, token as usize) {
            return Err(err("error: SetProp failed"));
        }
        match get_nonce(hwnd_u64).map_err(|e| err(format!("error: nonce readback {e}")))? {
            Some(back) if back == tag => return Ok(tag),
            _ => {
                let _ = remove_nonce_inner(hwnd_u64);
                return Err(err("error: nonce readback mismatch"));
            }
        }
    }
    Err(err("error: nonce install failed"))
}

fn remove_nonce_inner(hwnd_u64: u64) -> bool {
    let removed = crate::ffi::take_prop(hwnd_u64, PRODUCT_CLAIM_PROP).is_some();
    removed || get_nonce(hwnd_u64).ok().flatten().is_none()
}

/// Fresh read of the visible-membership lifetime tag. `None` means
/// verifiably no tag: a same-process HWND reuse starts without our
/// window-lifetime property, and a destroyed HWND reads back nothing.
/// Read-only; never mutates the window.
pub fn read_member_tag(hwnd_u64: u64) -> Option<String> {
    #[cfg(test)]
    {
        if fake::active(hwnd_u64) {
            return fake::with(hwnd_u64, |w| w.member_tag.clone()).flatten();
        }
    }
    let token = crate::ffi::get_prop(hwnd_u64, MEMBER_TAG_PROP)? as u64;
    if token == 0 {
        return None;
    }
    let tag = format!("{token:016x}");
    if valid_claim_tag(&tag) {
        Some(tag)
    } else {
        None
    }
}

// Test-only admission write-seam proof (offline): counts entries into
// `install_member_tag`, the single native write the admission preamble can
// perform (`SetProp` of our own member-tag property, fail-closed). Reads in
// `admit_observed` never touch this seam. Production behavior is unchanged:
// the counter is never read outside tests.
#[cfg(test)]
thread_local! {
    static INSTALL_TAG_ATTEMPTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Reset the member-tag install-attempt counter (test-only).
#[cfg(test)]
pub fn reset_install_tag_attempts() {
    INSTALL_TAG_ATTEMPTS.with(|slot| slot.set(0));
}

/// Read the member-tag install-attempt counter (test-only).
#[cfg(test)]
#[must_use]
pub fn install_tag_attempts() -> u64 {
    INSTALL_TAG_ATTEMPTS.with(|slot| slot.get())
}

/// Bind visible membership to a window-lifetime tag without rotating a live
/// tag. A surviving tag is the same window object's identity (properties die
/// with the window), so a restarted owner adopts it and the durable `.v2`
/// intent slot plus R12 preimages stay bound to the exact lifetime they were
/// written for. Only a window with no valid tag receives a fresh stamp, so
/// same-process HWND reuse still fails closed. Read-only when adopting.
pub fn ensure_member_tag(hwnd_u64: u64, owner_pid: u32) -> Result<String> {
    if let Some(tag) = read_member_tag(hwnd_u64) {
        return Ok(tag);
    }
    install_member_tag(hwnd_u64, owner_pid)
}

/// Stamp a fresh random window-lifetime tag for visible membership, then
/// read it back. Only call when admitting a window with no trusted stored
/// tag (first sight or same-process reuse repair), after the caller bound
/// the window to its expected identity. Overwrites only our own property
/// name, which no other writer uses. A readback mismatch fails closed with
/// no membership and no removal: the window died mid-install (the new
/// generation owns the number without our property) or a foreign value
/// appeared, and removing here could strip another owner's tag. Inert
/// residue fails closed on its own.
pub fn install_member_tag(hwnd_u64: u64, owner_pid: u32) -> Result<String> {
    #[cfg(test)]
    INSTALL_TAG_ATTEMPTS.with(|slot| slot.set(slot.get() + 1));
    for _ in 0..4 {
        let tag = generate_claim_tag(owner_pid);
        debug_assert!(valid_claim_tag(&tag));
        let Ok(token) = u64::from_str_radix(&tag, 16) else {
            return Err(err("error: member tag render"));
        };
        if token == 0 {
            continue;
        }
        if !crate::ffi::set_prop(hwnd_u64, MEMBER_TAG_PROP, token as usize) {
            return Err(err("error: SetProp failed"));
        }
        match read_member_tag(hwnd_u64) {
            Some(back) if back == tag => return Ok(tag),
            _ => return Err(err("error: member tag readback mismatch")),
        }
    }
    Err(err("error: member tag install failed"))
}

/// Tag-only nonce equality: the live window-lifetime property equals the
/// expected claim tag. Identity fencing stays with the caller.
#[must_use]
pub fn nonce_tag_matches(live: Option<&str>, expected: &str) -> bool {
    live.is_some_and(|tag| tag == expected)
}

/// Remove the nonce only when the live window still carries the expected
/// full process identity plus the exact claim tag. Verifies through the
/// identity-only recovery read before `RemoveProp`, holds the target
/// alive across the removal, and rechecks liveness plus the pid after.
/// Returns `true` when verifiably absent afterwards, `false` when a
/// different identity or tag owns the window now (recycled: retire the
/// claim, never touch the new owner). Never writes foreign windows.
pub fn remove_nonce_checked(
    hwnd_u64: u64,
    expected_tag: &str,
    expected_process: &ProcessIdentity,
    owner: &ProcessIdentity,
) -> Result<bool> {
    #[cfg(test)]
    {
        if fake::active(hwnd_u64) {
            // Test-only mirror of the production fencing below against the
            // fake: destroyed reads absent (nothing to remove), process/tag
            // mismatch retires without touching, exact match removes.
            let snap = match fake::snapshot(hwnd_u64) {
                Some(s) => s,
                None => return Ok(true),
            };
            if snap.process != *expected_process {
                return Ok(false);
            }
            match snap.nonce.as_deref() {
                None => return Ok(true),
                Some(tag) if nonce_tag_matches(Some(tag), expected_tag) => {}
                Some(_) => return Ok(false),
            }
            fake::with_mut(hwnd_u64, |w| w.nonce = None);
            return Ok(true);
        }
    }
    if !crate::ffi::is_window(hwnd_u64) {
        return Ok(true);
    }
    let snap = match query_recovery(hwnd_u64, owner) {
        Ok(s) => s,
        Err(e) => {
            let msg = e.to_string();
            if msg.starts_with("absent:") || msg.contains("sid/session mismatch") {
                return Ok(true);
            }
            return Err(err(format!("uncertain: nonce remove pre-read {msg}")));
        }
    };
    if snap.process != *expected_process {
        return Ok(false);
    }
    match snap.nonce.as_deref() {
        None => return Ok(true),
        Some(tag) if nonce_tag_matches(Some(tag), expected_tag) => {}
        Some(_) => return Ok(false),
    }
    let held = match hold_target_verified(snap.pid, &snap.process) {
        Ok(h) => h,
        Err(e) if e.to_string().starts_with("absent:") => return Ok(false),
        Err(e) => return Err(err(format!("uncertain: nonce remove held {e}"))),
    };
    let _ = remove_nonce_inner(hwnd_u64);
    let _ = &held;
    if !held.is_alive() || !pid_current(hwnd_u64, snap.pid) {
        return Err(err("uncertain: nonce remove post-pid changed"));
    }
    match get_nonce(hwnd_u64).map_err(|e| err(format!("error: nonce remove readback {e}")))? {
        None => Ok(true),
        Some(_) => Err(err("error: nonce remove failed")),
    }
}
