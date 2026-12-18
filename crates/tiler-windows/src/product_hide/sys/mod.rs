#![forbid(unsafe_code)]
use super::{
    HIDE_TIMEOUT_MS, ProductTeardown, REVEAL_TIMEOUT_MS, STORE_ACQUIRE_TIMEOUT_MS, WATCHER_POLL_MS,
    WATCHER_READY_TIMEOUT_MS, parse_watcher_ready, render_watcher_ready, shell_class_excluded,
    watcher_ready_filename,
};
use crate::lifecycle::{exe_paths_equal, is_medium_rid};
use crate::model::{
    MEMBER_TAG_PROP, PRODUCT_CLAIM_PROP, ProcessIdentity, ProductShowRestore, WindowClaimKind,
    WindowIdentity, WindowShowState, generate_claim_tag, product_show_restore, valid_claim_tag,
    watcher_may_restore,
};
use crate::native::{HeldProcess, IdentityError};
use crate::storage::{LEDGER_FILE_NAME, LedgerStore};
use crate::tiling_sys::IntentStorage;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod admission;
mod batch;
mod claims;
mod intent_slot;
mod joint;
mod nonce;
mod visibility;
mod watcher;

pub(crate) use admission::classify_claimed_for_hide;
pub use admission::{
    CandidateStatus, ManagedAdmitError, admit_managed_claim, admit_managed_claim_for_hide,
    classify_candidate, classify_candidate_for_hide,
};
pub use claims::{
    RehideOutcome, UncertainHideObservation, hide_managed_claim, hide_managed_claim_nonactivating,
    marked_visible, observe_uncertain_hide, rehide_known_claim, reveal_all_product,
    reveal_product_claim, reveal_product_claim_to, reveal_product_claim_to_nonactivating,
};
pub use intent_slot::{read_window_intent, write_window_intent};
pub use joint::hold_target_verified;
pub use nonce::{
    ProductSnapshot, ensure_member_tag, install_member_tag, install_nonce, nonce_tag_matches,
    query_recovery, read_member_tag, remove_nonce_checked,
};
#[cfg(test)]
pub use nonce::{install_tag_attempts, reset_install_tag_attempts};
pub use watcher::{
    cmd_watch_owner, spawn_watcher, stop_watcher, verify_watcher_ready, watcher_ready_path,
};
#[cfg(test)]
pub(crate) use watcher::{reset_verify_calls, verify_calls};

// `pub(crate)` facade re-exports preserve the original `sys::*` paths for
// consumers in other build configurations (tests, the later batch owner);
// some are unused in the production lib build.
#[allow(unused_imports)]
pub(crate) use batch::{
    BATCH_PHASE_DEADLINE_MS, BatchGateCheck, BatchGateVerdict, BatchHideContext, BatchHideOutcome,
    BatchHideRequest, BatchRehideContext, BatchRehideOutcome, BatchRevealContext,
    BatchRevealOutcome, BatchRevealRequest, BatchVisibilityWaiter, hide_claims_batch,
    rehide_claims_batch, reveal_claims_batch,
};
#[allow(unused_imports)]
pub(crate) use claims::{
    hide_managed_claim_with_mode, hide_managed_claim_with_mode_traced, maybe_cleanup_orphan,
    rehide_known_claim_traced, remove_product_note, reveal_product_claim_to_nonactivating_traced,
    reveal_product_claim_to_with_mode, reveal_product_claim_to_with_mode_traced,
};
#[allow(unused_imports)]
pub(crate) use intent_slot::{
    INTENT_SLOT_PROP, decode_intent_slot, encode_intent_slot, read_intent_slot,
    read_intent_slot_for, write_intent_slot, write_intent_slot_for,
};
#[allow(unused_imports)]
pub(crate) use joint::{
    HideCommit, HideFinish, PreparedReveal, RevealReady, batch_is_visible, check_claim_shape,
    classify_hide_finish, commit_hide_claim, durable_hide_claim, finish_reveal_guarded,
    pre_hide_checks, prepare_hide, prepare_reveal, reveal_show_cmd,
};
#[allow(unused_imports)]
pub(crate) use visibility::{
    BatchPollNote, MAX_VISIBILITY_POSTS, NA_POS_HIDE_FLAGS, NA_POS_SHOW_FLAGS, PollNote,
    VIEW_POST_API_POS, VIEW_POST_API_SHOW, VisibilityMode, VisibilityPostDiag, VisibilityPostTrace,
};

// Private cross-module helpers, re-exported at this level only so sibling
// modules (and the in-module tests below) keep their original `sys::*`
// access without widening any item past `sys`.
use joint::pid_current;
use nonce::get_nonce;
use visibility::{
    live_hwnd, post_async_pos_traced, post_async_traced, post_visibility_pos_traced,
    post_visibility_traced,
};

#[cfg(test)]
use intent_slot::{
    INTENT_FLOAT_MASK, INTENT_FLOAT_SHIFT, INTENT_HASH_SHIFT, INTENT_PID_MASK, INTENT_PID_SHIFT,
    INTENT_RESERVED_MASK, INTENT_STICKY_MASK, commit_intent_slot, intent_slot_hash,
};
#[cfg(test)]
use visibility::poll_visibility_traced;

type DynError = Box<dyn std::error::Error>;
type Result<T> = std::result::Result<T, DynError>;

fn err(msg: impl Into<String>) -> DynError {
    Box::new(std::io::Error::other(msg.into()))
}

fn store_err(e: crate::storage::StorageError) -> DynError {
    match e {
        crate::storage::StorageError::Ledger(_) => err("refuse: corrupt ledger"),
        crate::storage::StorageError::LockContended => err("refuse: another owner holds the store"),
        crate::storage::StorageError::DifferentOwner => {
            err("refuse: ledger owner changed under lease")
        }
        crate::storage::StorageError::Io(io) => err(format!("error: ledger store: {io}")),
    }
}

/// Offline native-window fake for joint-batch tests (test-only, never
/// compiled into production). Scripts the leaf OS reads/writes behind the
/// shared prepare/post/finish above - HWND liveness, PID/process binding,
/// product nonce and member-tag properties, `ShowWindowAsync` posts plus
/// visibility, and the target hold - while the phase state machine, the
/// ledger, and the outcome vocabulary stay real. Production logic never
/// branches on this: gates live in the leaf fns and fall through to the OS
/// for every unregistered HWND, so all existing tests (which never register)
/// keep their honest native-failure outcomes.
#[cfg(test)]
pub(crate) mod fake;

#[cfg(test)]
mod intent_slot_tests;

#[cfg(test)]
mod mode_tests;

/// Live topmost-band classification on owned inactive top-level windows.
/// Moved from the `native_topmost_hide` integration module in
/// `tests/product_hide.rs` into library `cfg(test)` scope so it can use
/// the `cfg(test)`-only owned-window fixture; production exposes no test
/// constructor. The pure gate (`project_topmost_hide_allowed`) stays
/// covered by the integration test of the same name.
#[cfg(all(test, windows))]
mod native_topmost_hide_tests;
