#![forbid(unsafe_code)]
//! End-to-end world composition over the production actuator.
//!
//! Every test drives the real `LiveNative` actuator plus the real `WorldOwner`
//! sequencing (capture, sequence, deliver, diff-apply, receipt, merge, ack)
//! with a simulated desktop through the shared harness in the parent module
//! (`live_tick` with `moving_prims`): `set_outer` physically moves the observed
//! frame, hide/reveal flip live visibility, and setters may lie. Shared rig
//! helpers (`env_with`, `admit_bare`, `script_live`, `one_area`, `live_tick`
//! and the scripted-native maps) come from the parent via `use super::*`;
//! composition-local helpers live here alongside the tests.

use super::*;
use tiler_core::world_report::FrameSetter;
use tiler_core::world_report::SendSource;

fn ref_workspace(value: Option<&tiler_core::world_report::WorkspaceRef>) -> Option<&str> {
    match value {
        Some(tiler_core::world_report::WorkspaceRef::Logical { workspace, .. }) => {
            Some(workspace.0.as_str())
        }
        _ => None,
    }
}

fn ref_target(value: Option<&tiler_core::world_report::WorkspaceRef>) -> Option<(&str, &str)> {
    match value {
        Some(tiler_core::world_report::WorkspaceRef::Logical { output, workspace }) => {
            Some((output.0.as_str(), workspace.0.as_str()))
        }
        _ => None,
    }
}

/// Mint the second logical workspace through the production trailing route,
/// then return to the first. `SelectTrailing` creates only when the current
/// trailing workspace is occupied; `SelectWorkspace` restores the fixture's
/// active view so tests exercise their own transition.
fn create_second_workspace(
    env: &mut Env,
    owner: &mut WorldOwner,
    out: &str,
    areas: &[super::super::MonitorArea],
    fulls: &[Rect],
) -> String {
    let first = owner.engine().logical_view(out).expect("first view");
    let observed = live_visible_observed();
    let tick = live_tick(
        env,
        owner,
        &observed,
        &[],
        areas,
        fulls,
        moving_prims(),
        0,
        Some(WorldCommand::SelectTrailing {
            output: Some(OutputId(out.to_owned())),
        }),
    );
    assert!(tick.reply.ready, "trailing select must settle");
    let second = owner.engine().logical_view(out).expect("second view");
    assert_ne!(second, first, "trailing select must mint a workspace");
    let observed = live_observed_all();
    let tick = live_tick(
        env,
        owner,
        &observed,
        &[],
        areas,
        fulls,
        moving_prims(),
        0,
        Some(WorldCommand::SelectWorkspace {
            output: OutputId(out.to_owned()),
            workspace: tiler_core::directional::WorkspaceId(first.clone()),
        }),
    );
    assert!(tick.reply.ready, "select back must settle");
    assert_eq!(
        owner.engine().logical_view(out).as_deref(),
        Some(first.as_str())
    );
    // Native-free selection view flights have no echo proof; the select-back
    // flight stays retained until a later selecting binding replaces it.
    second
}

fn scope_label(scope: &tiler_core::world_report::AuthorityScope) -> String {
    match scope {
        tiler_core::world_report::AuthorityScope::Output(output) => format!("{}/*", output.0),
        tiler_core::world_report::AuthorityScope::Workspace { output, workspace } => {
            format!("{}/{}", output.0, workspace.0)
        }
    }
}

/// Mover+sibling pair for follow tests: both admitted bare with scripted
/// live frames plus working hide/reveal claims.
fn admit_follow_pair(env: &mut Env, base_hwnd: u64) -> (WindowKey, WindowKey) {
    let mover = win_key(base_hwnd, 2301, "proc-201");
    let sibling = win_key(base_hwnd + 1, 2302, "proc-202");
    for (key, token) in [(&mover, "w1"), (&sibling, "w2")] {
        admit_bare(env, key, token);
        script_live(key, token, rect(0, 0, 800, 600), plain_facts());
        S_ADMIT.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(key))))
        });
        S_HIDE.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(valid_claim(key.hwnd, &identity_of(key))))
        });
        S_REVEAL.with(|m| m.borrow_mut().insert(key.hwnd, Ok(Revealed::Shown)));
    }
    (mover, sibling)
}

/// Current view, another ring workspace, and its numbered index. The second
/// workspace is minted through the production trailing-send route so the
/// fixture does not depend on a pre-v4 persistent empty workspace.
fn follow_target(
    env: &mut Env,
    owner: &mut WorldOwner,
    out: &str,
    areas: &[super::super::MonitorArea],
    fulls: &[Rect],
) -> (String, String, u8) {
    let current = owner.engine().logical_view(out).expect("current view");
    let target = create_second_workspace(env, owner, out, areas, fulls);
    let ring = owner.engine().logical_ring(out);
    let index = ring
        .iter()
        .position(|id| id == &target)
        .expect("target in ring") as u8
        + 1;
    (current, target, index)
}

fn published_view(reply: &tiler_core::world_report::WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|o| o.output.0 == output)
        .and_then(|o| o.logical_view.clone())
}

fn has_member_row(tick: &LiveTick, op: &str) -> bool {
    tick.members.iter().any(|a| a.operation_id == op)
}

/// Ambiguous member evidence: a raw attempt for `op` that proves no
/// arrival (post unreadable, off-target, or a refused/throwing setter).
/// Never a verdict; the core owns the hold.
fn has_ambiguous_member(tick: &LiveTick, op: &str, out: &str, ws: &str) -> bool {
    tick.members.iter().any(|a| {
        a.operation_id == op
            && ref_target(a.post.as_ref())
                .is_none_or(|(post_out, post_ws)| post_out != out || post_ws != ws)
    })
}

fn has_view_row(tick: &LiveTick, op: &str) -> bool {
    tick.views.iter().any(|a| a.operation_id == op)
}

fn has_any_attempt(tick: &LiveTick, op: &str) -> bool {
    has_member_row(tick, op) || has_view_row(tick, op)
}

/// Scopes of one tick reply as `scope=authority` pairs for failure output.
fn scope_summary(reply: &tiler_core::world_report::WorldReplyV4) -> Vec<String> {
    reply
        .scopes
        .iter()
        .map(|s| format!("{}={:?}", scope_label(&s.scope), s.authority))
        .collect()
}

/// Assert every published scope is controlled; otherwise panic with context.
fn assert_all_controlled(label: &str, reply: &tiler_core::world_report::WorldReplyV4) {
    assert!(
        reply.scopes.iter().all(|s| s.authority == Auth::Controlled),
        "{label}: held scopes: {:?}",
        scope_summary(reply)
    );
}

fn fake_backed_visible(hwnd: u64) -> bool {
    crate::product_hide::sys::fake::with(hwnd, |w| w.alive && w.visible).unwrap_or(false)
}

fn fake_backed_iconic(hwnd: u64) -> bool {
    crate::product_hide::sys::fake::with(hwnd, |w| w.alive && w.iconic).unwrap_or(false)
}

fn fake_backed_pid(hwnd: u64) -> u32 {
    crate::product_hide::sys::fake::with(hwnd, |w| if w.alive { w.pid } else { 0 }).unwrap_or(0)
}

fn fake_backed_identity(hwnd: u64) -> Option<ProcessIdentity> {
    crate::product_hide::sys::fake::with(hwnd, |w| {
        if w.alive {
            Some(w.process.clone())
        } else {
            None
        }
    })
    .flatten()
}

/// Production claim lanes with scripted leaves: the real admit/hide/reveal
/// plus ledger and nonce lifecycle over the `fake` backend, while frames,
/// visibility proofs, and identity reads ride the scripted desktop. This is
/// the narrow seam the scripted `S_ADMIT`/`S_HIDE` maps bypass.
fn cycle_prims() -> NativePrimitives {
    let real = NativePrimitives::default();
    NativePrimitives {
        observe: s_observe,
        window_pid: fake_backed_pid,
        shell_window: || 0,
        system_shell_path: || None,
        is_visible: fake_backed_visible,
        is_iconic: fake_backed_iconic,
        set_outer: s_set_outer_moving,
        foreground: || S_FG.with(|m| *m.borrow()),
        focus: |hwnd| S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true)),
        member_tag: crate::product_hide::sys::read_member_tag,
        hook_pending: || false,
        read_cursor: || None,
        warp_cursor: |_, _| true,
        dpi: s_dpi,
        process_identity: fake_backed_identity,
        read_topmost: |_| Some(false),
        set_topmost: real.set_topmost,
        admit: real.admit,
        hide_claim: real.hide_claim,
        reveal_claim: real.reveal_claim,
        reveal_claim_na: real.reveal_claim_na,
        batch_hide_claims: real.batch_hide_claims,
        batch_reveal_claims: real.batch_reveal_claims,
        move_size: |_| Some(false),
        observe_hidden: s_observe_hidden,
    }
}

fn cross_output_target(owner: &WorldOwner, output: &str) -> String {
    // The output's own active view: arrival needs no view switch, so the
    // frame plus visibility proof alone settles the crossing.
    owner
        .engine()
        .logical_view(output)
        .expect("target output view")
}

/// Live stage3a-send topology (20261022-1640): asymmetric FULL/work
/// geometries with a y-offset second output. A blind FULL-delta
/// translation of an edge tile cannot land here, so the core must publish
/// the actionable target slot with the desire; the seam writes it as part
/// of the move and proves arrival by the exact frame plus affinity.
fn asymmetric_send_areas() -> (Vec<super::super::MonitorArea>, Vec<Rect>) {
    let areas = vec![
        super::super::MonitorArea {
            device: DEV1.to_owned(),
            work: rect(0, 0, 2560, 1380),
            full: rect(0, 0, 2560, 1440),
            dpi: 96,
        },
        super::super::MonitorArea {
            device: DEV2.to_owned(),
            work: rect(2560, 355, 1920, 1032),
            full: rect(2560, 355, 1920, 1080),
            dpi: 96,
        },
    ];
    let fulls = vec![rect(0, 0, 2560, 1440), rect(2560, 355, 1920, 1080)];
    (areas, fulls)
}

/// The published slot must sit fully inside the target work area: the
/// live defect stranded the mover beyond it via FULL-delta translation.
fn assert_slot_in_work(slot: Rect, work: Rect) {
    assert!(
        slot.x >= work.x
            && slot.y >= work.y
            && slot.x + slot.w <= work.x + work.w
            && slot.y + slot.h <= work.y + work.h,
        "slot {slot:?} inside work {work:?}"
    );
}

fn mover_slot(reply: &tiler_core::world_report::WorldReplyV4, window: &str) -> Rect {
    let row = reply
        .windows
        .iter()
        .find(|w| w.lifetime.0 == window)
        .expect("mover row");
    assert_eq!(
        row.membership_authority,
        Auth::Controlled,
        "mover membership desired"
    );
    assert_eq!(
        row.frame_authority,
        Auth::Controlled,
        "core owns the target geometry, never a native remap guess"
    );
    row.effective_frame
        .expect("core publishes the actionable target slot pre-arrival")
}

fn mover_live(token: &str) -> Rect {
    live_visible_observed()
        .iter()
        .find(|w| w.token == token)
        .expect("mover stays visible")
        .visible
}

#[path = "world_native_composition_follow_tests.rs"]
mod follow_cases;
#[path = "world_native_composition_transfer_tests.rs"]
mod transfer_cases;
#[path = "world_native_composition_world_tests.rs"]
mod world_cases;
