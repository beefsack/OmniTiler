#![forbid(unsafe_code)]
use super::*;

/// Maximum hydration-candidate rows carried in one normal rejection detail
/// record. Restart hydration sets are small (one domain's staged floats
/// plus its tiled rows); the cap keeps normal-log expansion bounded while
/// `total`/`omitted` keep the count exact. Integer geometry plus opaque
/// tokens only: no HWNDs, pids, paths, or titles.
#[cfg(test)]
pub(super) const RESTART_HYDRATION_DETAIL_CAP: usize = 8;

/// Bounded candidate facts for a rejected hydration attempt, for the normal
/// log. `total` is the exact row count; only the first
/// [`RESTART_HYDRATION_DETAIL_CAP`] rows are carried and `omitted` counts
/// the rest, so the record never grows with the domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(test)]
pub(super) struct HydrationCandidate<'a> {
    pub token: &'a str,
    pub rect: Rect,
    pub floating: bool,
    pub hints: WindowSizeHints,
}

#[cfg(test)]
pub(super) fn bounded_hydration_candidates(rows: &[HydrationCandidate<'_>]) -> serde_json::Value {
    let total = rows.len();
    let candidates: Vec<serde_json::Value> = rows
        .iter()
        .take(RESTART_HYDRATION_DETAIL_CAP)
        .map(|row| {
            serde_json::json!({
                "window": row.token,
                "rect": [row.rect.x, row.rect.y, row.rect.w, row.rect.h],
                "floating": row.floating,
                "min": [row.hints.min_w, row.hints.min_h],
                "max": [row.hints.max_w, row.hints.max_h],
            })
        })
        .collect();
    serde_json::json!({
        "total": total,
        "omitted": total.saturating_sub(candidates.len()),
        "candidates": candidates,
    })
}

/// Admit first-seen fullscreen windows as born-held workspace members (KDE
/// initial-fullscreen-hold parity): managed membership with a slotless
/// synthetic floating Engine observation, never a tile slot. First-seen
/// applies regardless of app/project properties after a restart: a
/// restart-owned frame (our restoration metadata still on the window) is a
/// born hold like any first observed fullscreen, and the Win+F11 shortcut
/// still exits through those properties. A later fullscreen on a slotted
/// member or a lifetime-known non-fullscreen window is a managed overlay
/// transition, never born again. Membership carries the lifetime tag,
/// identity, and Engine token (supporting hide/reveal/recovery with no
/// native writes); floating observation is true only for the born hold, and
/// no `member_rects` slot is faked (the row rect / hidden snapshot carries
/// the native frame). Release happens on the first verified non-fullscreen
/// observation (or close), when normal fresh admission takes over; a first
/// exit to maximized converges through the existing admission clear.
pub(super) fn admit_born_fullscreen(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    retained: &[RetainedRow],
    areas: &[MonitorArea],
) -> Vec<String> {
    let mut admitted: Vec<String> = Vec::new();
    let log_path = state.log_path.clone();
    for row in retained {
        if !row.fullscreen {
            continue;
        }
        let Some(frame) = row.rect else {
            continue;
        };
        if state.member_home(&row.key).is_some()
            || state.member_tokens.contains_key(&row.key)
            || state.hidden_claims.keys().any(|k| k.hwnd == row.key.hwnd)
        {
            continue;
        }
        let known_slot = state.member_rects.contains_key(&row.token);
        if !tiler_core::window_policy::should_hold_born_fullscreen(
            true,
            known_slot,
            state.seen_nonfullscreen.contains(&row.key),
        ) {
            continue;
        }
        if holdable_key(state, me, row.key.hwnd).is_none_or(|key| key != row.key) {
            continue;
        }
        let live = match HeldProcess::open(row.key.pid).and_then(|held| held.identity()) {
            Ok(live) => live,
            Err(_) => continue,
        };
        if live.pid != row.key.pid || live.process_creation != row.key.creation {
            continue;
        }
        let stale = crate::native_guards::reused_hwnd_stale(
            &state.member_tokens.keys().cloned().collect::<Vec<_>>(),
            &state.hidden_claims.keys().cloned().collect(),
            &row.key,
        );
        for dead in stale {
            drop_member_state(state, &dead);
        }
        if state.member_home(&row.key).is_some() || state.member_tokens.contains_key(&row.key) {
            continue;
        }
        let member_tag = match crate::product_hide::sys::ensure_member_tag(row.key.hwnd, me.pid) {
            Ok(tag) => tag,
            Err(_) => continue,
        };
        let post_ok = crate::product_hide::sys::hold_target_verified(live.pid, &live).is_ok()
            && pid_current(row.key.hwnd, live.pid)
            && crate::product_hide::sys::read_member_tag(row.key.hwnd).as_deref()
                == Some(member_tag.as_str());
        if !post_ok {
            continue;
        }
        let token = row.token.clone();
        let output = output_for_rect(areas, &frame);
        state.ensure_device(&output);
        // Homing is core-owned: the adapter binds only the mechanical
        // token/identity/tag triple, never a workspace.
        state.member_tokens.insert(row.key.clone(), token.clone());
        state.member_identity.insert(row.key.clone(), live);
        state.member_tags.insert(row.key.clone(), member_tag);
        // Hidden-snapshot seed only (never a tile slot): a born hold that
        // is later hidden needs an existing snapshot for row assembly,
        // while visible rows always use the fresh row rect. `known_slot`
        // checks treat born keys as slotless regardless of this seed, and
        // release drops it so a first exit to maximized clears normally.
        state.member_rects.insert(token.clone(), frame);
        if state.born_fullscreen.insert(row.key.clone()) {
            log_json_at(
                &log_path,
                serde_json::json!({
                    "event": "initial-fullscreen-held",
                    "window": token,
                }),
            );
        }
        admitted.push(output);
    }
    admitted
}

/// Slotless maximized admission (R-MAX-03 / KDE floating parity): first-seen
/// maximized, non-fullscreen retained windows without workspace membership
/// and without a retained tile slot join the active workspace slotless:
/// membership plus stable token, identity, and lifetime tag for hide/reveal
/// and focus, but no `member_rects` tile slot, no Engine exception, and no
/// hold set. A floating workspace therefore preserves the native frame (the
/// mode-gated clear skips) while select-away/back still hides and reveals.
/// Born-maximized overlay policy (both `core.born_maximized` values) is
/// core-owned from the captured facts: the adapter keeps no keep-overlay
/// latch. The D4 automatic fixed latch resolves later, on the
/// worker-proven hint, under the live predicate plus the canonical tile
/// override (see `rows::resolve_fixed_latch`); admission itself never
/// queries. Same exact-lifetime, scope, hosted-child, and proof fences
/// as the born-fullscreen admission.
pub(super) fn admit_slotless_maximized(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    retained: &[RetainedRow],
    areas: &[MonitorArea],
) -> Vec<String> {
    let mut admitted: Vec<String> = Vec::new();
    let log_path = state.log_path.clone();
    for row in retained {
        let is_member = state.member_home(&row.key).is_some()
            || state.member_tokens.contains_key(&row.key)
            || state.hidden_claims.keys().any(|k| k.hwnd == row.key.hwnd);
        if !tiler_core::window_policy::should_admit_slotless_maximized(
            row.maximized,
            row.fullscreen,
            is_member,
            state.member_rects.contains_key(&row.token),
        ) {
            continue;
        }
        let Some(frame) = row.rect else {
            continue;
        };
        // Gaming safety: once captured eligibility has passed, never
        // open the owner process for slotless admission when the live
        // window is fullscreen or unreadable (a fullscreen game carrying
        // `WS_MAXIMIZE` must not reach `HeldProcess::open` here). This
        // is the membership identity lane, not a hint query; the live
        // verdict closes the capture-to-admission race without spending
        // native reads on rows the eligibility rule already disqualified.
        if live_fullscreen_refuses_hint_query(row.key.hwnd) {
            continue;
        }
        if holdable_key(state, me, row.key.hwnd).is_none_or(|key| key != row.key) {
            continue;
        }
        let live = match HeldProcess::open(row.key.pid).and_then(|held| held.identity()) {
            Ok(live) => live,
            Err(_) => continue,
        };
        if live.pid != row.key.pid || live.process_creation != row.key.creation {
            continue;
        }
        let stale = crate::native_guards::reused_hwnd_stale(
            &state.member_tokens.keys().cloned().collect::<Vec<_>>(),
            &state.hidden_claims.keys().cloned().collect(),
            &row.key,
        );
        for dead in stale {
            drop_member_state(state, &dead);
        }
        if state.member_home(&row.key).is_some() || state.member_tokens.contains_key(&row.key) {
            continue;
        }
        let member_tag = match crate::product_hide::sys::ensure_member_tag(row.key.hwnd, me.pid) {
            Ok(tag) => tag,
            Err(_) => continue,
        };
        let post_ok = crate::product_hide::sys::hold_target_verified(live.pid, &live).is_ok()
            && pid_current(row.key.hwnd, live.pid)
            && crate::product_hide::sys::read_member_tag(row.key.hwnd).as_deref()
                == Some(member_tag.as_str());
        if !post_ok {
            continue;
        }
        let token = row.token.clone();
        let output = output_for_rect(areas, &frame);
        state.ensure_device(&output);
        // Homing is core-owned: the adapter binds only the mechanical
        // token/identity/tag triple, never a workspace.
        state.member_tokens.insert(row.key.clone(), token.clone());
        state.member_identity.insert(row.key.clone(), live);
        state.member_tags.insert(row.key.clone(), member_tag);
        // Record the exact slotless-max birth for the D4 latch: the
        // first proven hint result consumes it (tile override and the
        // current fixed predicate decide at merge, before capture).
        state.fixed_birth_candidates.insert(row.key.clone());
        // No tile seed and no fixed verdict here: tiled row assembly
        // reserves the overlay slot, or the one-shot clear permits
        // ordinary observed admission. A fixed max-birth latches on the
        // worker-proven hint at merge time (canonical tile override in
        // the intent snapshot wins there, D7).
        log_json_at(
            &log_path,
            serde_json::json!({
                "event": "maximize-admitted-slotless",
                "window": token,
            }),
        );
        admitted.push(output);
    }
    admitted
}
