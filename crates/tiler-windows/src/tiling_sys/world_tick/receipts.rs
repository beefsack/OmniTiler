//! Receipt acknowledgement and proven-transfer merge: close-receipt
//! pruning plus independent fresh proof before the receipt maps merge.

use super::super::world_diff::{FreshHost, LogicalViewWrite, NativeOps};
use super::super::world_native::LiveNative;
use std::collections::HashMap;

/// Acknowledge exactly the delivered close receipts the core incorporated
/// and prune exact-equality pairs from the adapter close map. Shared by
/// both command legs so the ack contract cannot drift between them.
pub(super) fn ack_close_receipts(
    world: &mut super::super::world_owner::WorldOwner,
    pending_closed: &mut std::collections::BTreeMap<String, super::super::retained::PendingClosed>,
    reply: &tiler_core::world_report::WorldReplyV4,
    applied_homing: &mut std::collections::HashMap<String, (String, String)>,
) -> super::super::world_sequencer::AckOutcome {
    let mut pending = std::mem::take(pending_closed);
    let (ack_outcome, pruned) = world.ack(reply, &mut pending);
    *pending_closed = pending;
    for token in pruned {
        applied_homing.remove(&token);
    }
    ack_outcome
}

/// Merge applied transfer effects into the proven receipt maps. Each
/// staged raw attempt with post proof at the target revalidates against
/// independent fresh native proof (never the native cache alone): a window
/// transfer merges only when the live homing still names the target under
/// full identity/tag checks (plus, for tiled rows, the exact live frame
/// on the target), and a view or migration merges only when the live view
/// still names the target. Attempts whose post proof is elsewhere merge
/// nothing. Floating membership-only crossings preserve the physical frame
/// while arriving logically: an accepted attempt merges through the
/// no-effect proof below (identity plus preserved frame plus visibility),
/// never on a reinterpreted physical output. Empty views merge only on
/// explicit finished batch proof (the live view names the target with zero
/// stray visibility), never on a desired id echo when no work ran.
pub(in super::super) fn merge_applied_transfers(
    reply: &tiler_core::world_report::WorldReplyV4,
    member_attempts: &[tiler_core::world_report::MemberAttempt],
    view_attempts: &[LogicalViewWrite],
    fresh: &FreshHost,
    native: &mut LiveNative,
    proven_h: &mut HashMap<String, (String, String)>,
    proven_v: &mut HashMap<String, String>,
) {
    use tiler_core::world_report::{FrameSetter, MemberDisposition, TransferKind};
    for transfer in &reply.transfers {
        let proven = match &transfer.kind {
            TransferKind::Window(window) => member_attempts.iter().any(|attempt| {
                attempt.operation_id == transfer.operation_id
                    && attempt.window == *window
                    && attempt.target_output == transfer.target_output
                    && attempt.target_workspace == transfer.target_workspace
                    && (attempt.post.as_ref().is_some_and(|reference| {
                        workspace_ref_covers(
                            reference,
                            &transfer.target_output,
                            &transfer.target_workspace,
                        )
                    }) || (matches!(
                        attempt.disposition,
                        MemberDisposition::Called(FrameSetter::Accepted)
                    ) && reply
                        .windows
                        .iter()
                        .any(|row| row.lifetime == *window && row.floating)
                        && fresh.baseline.get(&window.0).is_some_and(|base| {
                            super::super::world_diff::float_no_effect_proven(
                                native,
                                base,
                                &fresh.stored_tags,
                            )
                        })))
            }),
            TransferKind::View | TransferKind::Migration => view_attempts.iter().any(|attempt| {
                attempt.operation_id == transfer.operation_id
                    && attempt.target_output == transfer.target_output
                    && attempt.target_workspace == transfer.target_workspace
                    && attempt.post.as_deref() == Some(transfer.target_workspace.as_str())
            }),
        };
        if !proven {
            continue;
        }
        // Independent fresh proof at merge time: the raw post alone
        // never merges. A recycled HWND or a raced hide between the
        // diff pass and this snapshot must not plant a receipt.
        match &transfer.kind {
            TransferKind::Window(window) => {
                if native.read_homing(&window.0).is_some_and(|(out, ws)| {
                    out == transfer.target_output.0 && ws == transfer.target_workspace
                }) && tiled_frame_matches(reply, native, &window.0)
                {
                    proven_h.insert(
                        window.0.clone(),
                        (
                            transfer.target_output.0.clone(),
                            transfer.target_workspace.clone(),
                        ),
                    );
                }
            }
            TransferKind::View | TransferKind::Migration => {
                if native.read_view(&transfer.target_output.0).as_deref()
                    == Some(transfer.target_workspace.as_str())
                {
                    proven_v.insert(
                        transfer.target_output.0.clone(),
                        transfer.target_workspace.clone(),
                    );
                }
            }
        }
    }
}

/// Tiled frame revalidation for one window transfer at merge time: rows
/// with a tiled effective frame require the exact live frame (a held app
/// size or a raced move between the diff pass and this snapshot holds
/// the merge); membership-only rows (floating, no frame) skip the check
/// and settle on the homing plus visibility proof alone.
pub(super) fn tiled_frame_matches(
    reply: &tiler_core::world_report::WorldReplyV4,
    native: &mut LiveNative,
    token: &str,
) -> bool {
    let Some(row) = reply.windows.iter().find(|row| row.lifetime.0 == token) else {
        return true;
    };
    if row.floating {
        return true;
    }
    let Some(target) = row.effective_frame else {
        return true;
    };
    native.read_frame(token).is_some_and(|live| live == target)
}

/// Whether one typed workspace reference proves exactly `output` plus the
/// logical workspace token. Only the logical namespace can prove a logical
/// transfer target; a native reference never does, even when its native id
/// happens to spell the same token.
pub(super) fn workspace_ref_covers(
    reference: &tiler_core::world_report::WorkspaceRef,
    output: &tiler_core::directional::OutputId,
    workspace: &str,
) -> bool {
    match reference {
        tiler_core::world_report::WorkspaceRef::Logical {
            output: scope_output,
            workspace: scope_workspace,
        } => scope_output == output && scope_workspace.0 == workspace,
        tiler_core::world_report::WorkspaceRef::Native { .. } => false,
    }
}
