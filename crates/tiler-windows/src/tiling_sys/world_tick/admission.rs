//! Mechanical admission preamble: stable-token binding, lifetime
//! tags, intent-snapshot refresh, and frame snapshots. Never policy.

use super::super::{MonitorArea, ObservedWindow, RetainedRow, TileLoop};

/// Mechanical admission preamble: bind observed windows to stable tokens
/// plus stored identity and stamped lifetime tags. Admission verifies the
/// holdable key, live identity, scope fence, and hosted-child gate, then
/// stamps the visible-membership tag; it never assigns workspaces, never
/// touches rings/views, and never commits policy. Prunes only
/// verified-closed lifetimes (dropped from the member maps once the close
/// receipt pruned the native queue) and recycled-HWND stale entries.
pub(super) fn admit_observed(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    observed: &[ObservedWindow],
) {
    let _cost_span = super::super::trace::cost_span(super::super::trace::CostBucket::Admission);
    for window in observed {
        let key = crate::native_guards::WindowKey {
            hwnd: window.hwnd,
            pid: window.identity.pid,
            creation: window.identity.process_creation.clone(),
        };
        // Recycled-HWND stale repair (cross-process): the fresh enumeration
        // is authoritative, so any other same-HWND member is a destroyed
        // window whose number the OS recycled. Hidden claims own their HWND
        // through the ledger/audit path and never drop here. Verified
        // retirement only: the stale tag must no longer read live (or the
        // window is gone) before any table drops; a queued verified close
        // rides the next report so the core forgets the slot.
        let stale = crate::native_guards::reused_hwnd_stale(
            &state.member_tokens.keys().cloned().collect::<Vec<_>>(),
            &state.hidden_claims.keys().cloned().collect(),
            &key,
        );
        for dead in stale {
            let stored = state.member_tags.get(&dead).cloned().unwrap_or_default();
            if stored.is_empty() {
                continue;
            }
            let live_tag = crate::product_hide::sys::read_member_tag(dead.hwnd);
            let live_ok = crate::native_guards::visible_lifetime_ok(&stored, live_tag.as_deref())
                && crate::ffi::window_pid(dead.hwnd) == dead.pid;
            if live_ok {
                continue;
            }
            if let (Some(token), Some(loc)) = (
                state.member_tokens.get(&dead).cloned(),
                state.member_home(&dead),
            ) && !token.is_empty()
            {
                state.pending_closed.insert(
                    token,
                    super::super::retained::PendingClosed {
                        output: loc.output,
                        workspace: loc.workspace,
                    },
                );
            }
            super::super::rows::drop_member_state(state, &dead);
        }
        if state.member_tokens.contains_key(&key) {
            continue;
        }
        if state.hidden_claims.keys().any(|k| k.hwnd == key.hwnd) {
            continue;
        }
        // Holdable-key plus live identity proof (same-HWND reuse fails
        // closed): the stored tables bind full identity or nothing.
        let Some(held) = super::super::fullscreen::holdable_key(state, me, key.hwnd) else {
            continue;
        };
        if held != key {
            continue;
        }
        let live = match crate::native::HeldProcess::open(key.pid)
            .ok()
            .and_then(|held| held.identity().ok())
        {
            Some(live) => live,
            None => continue,
        };
        if live.pid != key.pid
            || live.process_creation != key.creation
            || live.exe_path != window.identity.exe_path
        {
            continue;
        }
        if !crate::tiling::scope_allows(&state.scope, &live.exe_path) {
            continue;
        }
        if !super::super::inspection::hosted_gate_allows(
            &live.exe_path,
            key.hwnd,
            key.pid,
            &state.scope_hosts,
        ) {
            continue;
        }
        let member_tag = match crate::product_hide::sys::ensure_member_tag(key.hwnd, me.pid) {
            Ok(tag) => tag,
            Err(_) => continue,
        };
        let post_ok = crate::product_hide::sys::hold_target_verified(live.pid, &live).is_ok()
            && crate::ffi::window_pid(key.hwnd) == key.pid
            && crate::product_hide::sys::read_member_tag(key.hwnd).as_deref()
                == Some(member_tag.as_str());
        if !post_ok {
            continue;
        }
        state
            .member_tokens
            .insert(key.clone(), window.token.clone());
        state.member_identity.insert(key.clone(), live);
        state.member_tags.insert(key.clone(), member_tag);
        // R14 adoption baseline: adapter evidence only, never a window write
        // and never an exit authority. A store failure fails closed for the
        // baseline alone and never blocks admission.
        super::super::adoption_baseline::capture_with_trace(
            &state.preimage_dir,
            window,
            state.trace,
            &state.log_path,
        );
        // Trace-only token<->HWND join for native correlation: the stable
        // token plus the full member identity (HWND/PID/creation). No
        // titles, exe paths, or raw input. Fresh admissions only.
        if state.trace {
            super::super::trace::log_json_at(
                &state.log_path,
                serde_json::json!({
                    "event": "member-admitted",
                    "tick": state.tick,
                    "window": window.token.clone(),
                    "hwnd": key.hwnd,
                    "pid": key.pid,
                    "creation": key.creation,
                }),
            );
        }
    }
}

/// Refresh the per-tick intent snapshot from the canonical packed slot for
/// each currently bound member. Unreadable or foreign-lifetime slots leave
/// their key absent (unknown, never an inferred desire).
pub(in super::super) fn refresh_intent_snapshot(state: &mut TileLoop) {
    let _cost_span = super::super::trace::cost_span(super::super::trace::CostBucket::Intent);
    state
        .intent_snapshot
        .retain(|key, _| state.member_tokens.contains_key(key));
    for key in state.member_tokens.keys() {
        // Offline fixtures have synthetic HWNDs; keep their seeded intent.
        #[cfg(test)]
        if !crate::ffi::is_window(key.hwnd)
            && !crate::product_hide::sys::fake::marker_active(key.hwnd)
            && state.intent_snapshot.contains_key(key)
        {
            continue;
        }
        let read = state
            .member_tags
            .get(key)
            .and_then(|tag| super::super::world_native::intent_storage_of(key, tag));
        if let Some(storage) = read {
            if let Some(existing) = state.intent_snapshot.get_mut(key) {
                *existing = storage;
            } else {
                state.intent_snapshot.insert(key.clone(), storage);
            }
        } else {
            state.intent_snapshot.remove(key);
        }
    }
}

/// Refresh mechanical snapshots: last-known frames per token for overlay
/// slots and hidden snapshots. Tiled members refresh their tile slot;
/// floating lanes (sticky, automatic fixed, core floats, born holds) track
/// the live frame in `float_rects` and never plant a tile slot (automatic
/// floats additionally drop any first-contact seed).
pub(in super::super) fn snapshot_frames(state: &mut TileLoop, observed: &[ObservedWindow]) {
    let _cost_span = super::super::trace::cost_span(super::super::trace::CostBucket::Snapshot);
    for window in observed {
        let key = crate::native_guards::WindowKey {
            hwnd: window.hwnd,
            pid: window.identity.pid,
            creation: window.identity.process_creation.clone(),
        };
        let Some(bound) = state.member_tokens.get(&key).cloned() else {
            continue;
        };
        if bound != window.token {
            continue;
        }
        let float_lane = state.sticky_of(&key)
            || state.fixed_auto_seen.contains(&key)
            || state.core_is_float_token(&bound)
            || state.born_fullscreen.contains(&key);
        if float_lane {
            state.float_rects.insert(bound.clone(), window.visible);
            if state.fixed_auto_seen.contains(&key) || state.core_is_automatic_token(&bound) {
                state.member_rects.remove(&bound);
            }
            continue;
        }
        state.member_rects.insert(bound, window.visible);
    }
}

/// Bind first-seen fullscreen and maximized members without allocating a
/// tile slot until the core owns the transition.
pub(super) fn admit_retained(
    state: &mut TileLoop,
    me: &crate::model::ProcessIdentity,
    retained: &[RetainedRow],
    areas: &[MonitorArea],
) {
    let _cost_span = super::super::trace::cost_span(super::super::trace::CostBucket::Admission);
    super::super::restart::admit_born_fullscreen(state, me, retained, areas);
    super::super::restart::admit_slotless_maximized(state, me, retained, areas);
}
