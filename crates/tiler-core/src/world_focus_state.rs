//! Owned focus, cursor/hover, and return-memory substate for
//! [`crate::world_engine::WorldState`].
//!
//! Holds the retained execution subject (`logical_focus_cursor`), retained
//! focus request (`pending_focus`), workspace return memory
//! (`last_active_window`), cursor/hover history (`last_cursor`, `prev_cursor`,
//! `last_cursor_hit`, `prev_cursor_hit`), fresh-window homing memory (`fresh_focus`), and
//! automatic-focus identity/spend state (`admission_focus_spent`,
//! `automatic_focus_tokens`), plus per-run batch focus scratch
//! (`batch_base_focus`, `batch_command_focus`, `implicit_event_focus`).

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId};
use crate::fresh_focus::FreshFocusMemory;
use crate::session::DomainKey;
use crate::world_close_focus::PendingFocus;
use crate::world_cursor::PendingWarp;
use crate::world_report::ViewRef;

#[derive(Debug, Clone)]
pub(crate) struct DetachedCursorGuard {
    pub(crate) issued_observation: u64,
    pub(crate) refused_preimage: Option<ViewRef>,
}

#[derive(Debug, Clone)]
pub(crate) struct FocusState {
    /// Lifetimes that have spent automatic admission. Explicit close clears
    /// the mark; complete inventory absence clears it only if no other
    /// liveness source remains. A retained layout restore slot still
    /// counts as live here, even when the window is absent from inventory.
    pub(crate) admission_focus_spent: BTreeSet<String>,
    pub(crate) automatic_focus_tokens: BTreeMap<WindowId, u64>,
    pub(crate) pending_focus: Option<PendingFocus>,
    /// One retained cursor-warp request, independent of `pending_focus`: the
    /// focus row may settle while the warp still awaits adapter spend or a
    /// final retry. Never more than one; `None` publishes no request.
    pub(crate) pending_warp: Option<PendingWarp>,
    /// Mint counter for warp ids: incremented on every mint, so a cleared
    /// request id is never reused.
    pub(crate) warp_mint_seq: u64,
    pub(crate) last_cursor: Option<(i32, i32)>,
    pub(crate) prev_cursor: Option<(i32, i32)>,
    // Normalized cursor hit of the last accepted report and of the one
    // before it, shifted beside the cursor pair on every accepted run.
    // Close attribution reads `prev_cursor_hit` to tell a genuine entry
    // onto the host fallback (previous hit was not the fallback) from
    // motion inside a window the pointer already covered.
    pub(crate) last_cursor_hit: Option<WindowId>,
    pub(crate) prev_cursor_hit: Option<WindowId>,
    pub(crate) fresh_focus: FreshFocusMemory,
    pub(crate) last_active_window: BTreeMap<DomainKey, WindowId>,
    /// The one cross-kind focus recency order (oldest first): every
    /// canonical focus recording demote-appends its window, tiled and
    /// floating alike. Positive-close survivor selection scans it
    /// newest-first filtered by current homing; workspace single-slot
    /// memory and the tiled-only MRU/history orders stay separate and
    /// unchanged for their other consumers. In-memory only: a restart
    /// starts empty and close selection then falls back to the tiled
    /// return order and deterministic float order.
    pub(crate) focus_recency: Vec<WindowId>,
    /// Host fallback observed in a close report whose fresh correction
    /// rejected it, so canonical recording skipped it there. It records
    /// later, once: when the correction has retired unapplied (vetoed,
    /// failed, or superseded) and that window is still the observed
    /// focus, its focus was user intent after all (or the correction is
    /// gone); while the correction is still pending it stays unrecorded
    /// so a slow adapter cannot corrupt recency ahead of the survivor.
    /// Cleared when a different window is observed focused instead.
    pub(crate) skipped_close_fallback: Option<WindowId>,
    pub(crate) logical_focus_cursor: Option<WindowId>,
    /// Latched active output for implicit active switch/fresh resolution.
    /// Seeded by the first usable pointer sample, advanced by sampled
    /// pointer crossings and by confirmed pending candidates only.
    pub(crate) active_output: Option<OutputId>,
    /// Previous sampled pointer output, kept separate from `active_output`
    /// so a confirmed directional crossing never moves the pointer baseline.
    pub(crate) prev_pointer_output: Option<OutputId>,
    /// Point of the last usable pointer sample, retained beside
    /// `prev_pointer_output` across null samples. Independent of
    /// `prev_cursor`, which re-seeds on reappearance after a gap and
    /// would misclassify a genuine post-gap crossing as stationary.
    pub(crate) prev_pointer_point: Option<(i32, i32)>,
    pub(crate) pending_active_candidate: Option<PendingActiveCandidate>,
    pub(crate) detached_cursor_guards: BTreeMap<OutputId, DetachedCursorGuard>,
    pub(crate) batch_base_focus: BTreeMap<DomainKey, Option<WindowId>>,
    pub(crate) batch_command_focus: BTreeSet<WindowId>,
    pub(crate) implicit_event_focus: Option<WindowId>,
}

/// Keyboard focus whose observed destination membership still needs proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingActiveCandidate {
    pub(crate) window: WindowId,
    pub(crate) destination: DomainKey,
    pub(crate) command_seq: u64,
}

impl Default for FocusState {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusState {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            admission_focus_spent: BTreeSet::new(),
            automatic_focus_tokens: BTreeMap::new(),
            pending_focus: None,
            pending_warp: None,
            warp_mint_seq: 0,
            last_cursor: None,
            prev_cursor: None,
            last_cursor_hit: None,
            prev_cursor_hit: None,
            fresh_focus: FreshFocusMemory::default(),
            last_active_window: BTreeMap::new(),
            focus_recency: Vec::new(),
            skipped_close_fallback: None,
            logical_focus_cursor: None,
            active_output: None,
            prev_pointer_output: None,
            prev_pointer_point: None,
            pending_active_candidate: None,
            detached_cursor_guards: BTreeMap::new(),
            batch_base_focus: BTreeMap::new(),
            batch_command_focus: BTreeSet::new(),
            implicit_event_focus: None,
        }
    }
}
