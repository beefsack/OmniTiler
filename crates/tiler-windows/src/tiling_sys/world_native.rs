#![forbid(unsafe_code)]
//! Production native actuator plus truthful applied-receipt capture.
//!
//! [`LiveNative`] is the real [`NativeOps`](super::world_diff::NativeOps)
//! implementation for the world route: every read is a fresh native
//! visibility/frame/claim/identity re-read, every setter goes through the
//! existing identity/claim-verified mechanisms, and every receipt is proven
//! by a fresh read afterward. The setter boolean is never proof.
//!
//! Owner route: both world-tick entry points (`run_observation_tick` and
//! `run_world_command` in [`super::world_tick`]) assemble it per turn via
//! [`LiveNative::assemble`] with [`NativePrimitives::default()`], apply the
//! accepted reply through it, and merge only the proven receipt updates
//! into the adapter's applied homing/views. Nothing here runs outside an
//! owner tick or command.
//!
//! Native rules reused, never reinvented:
//! - Hide/reveal run the accepted `product_hide::sys` claim path
//!   (`admit_managed_claim_for_hide` + `hide_managed_claim` /
//!   `reveal_product_claim_to`) with the same admission fences as the hide
//!   effects (scope, hosted child, visible lifetime,
//!   topmost exception). Commit owns the claim before any post; mechanical caches (`workspaces` assignment, `hidden_claims`)
//!   update only at commit, and visibility proof afterwards decides the
//!   receipt. A mismatch between cache and live visibility reads back as
//!   unknown (hold), never as a fabricated Applied.
//! - Geometry writes convert the desired visible frame to the native outer
//!   frame through the measured insets (`FrameInsets::visible_to_outer`,
//!   the same conversion as the legacy write path) and post one
//!   `SetWindowPos` with `SWP_NOACTIVATE | SWP_NOZORDER`. A cross-monitor
//!   write that changes the window DPI under the call reasserts the same
//!   intended frame once through the fresh insets (invalidated placement,
//!   never a clamp). A recycled HWND
//!   (pid/creation drift across the call) is ambiguous, never success.
//! - Focus is one `SetForegroundWindow`; the async activation may land
//!   after the setter returns, so only a fresh independent foreground
//!   read proves arrival. Event-driven in-flight tracking in the diff
//!   tells the product's own prior landing apart from a genuine foreign
//!   competitor on a later switch; no barrier, timer, retry, or replay.
//! - The core is the sole logical authority. No native workspace property
//!   is written or read as policy: views and membership live in the core,
//!   and the adapter retains only proven applied homes/views plus output
//!   wire ids, proved through live visibility plus claim/identity reads.
//! - Invalidation is polled before every native effect; at-most-once
//!   ambiguity follows the shared [`NativeOps`](super::world_diff::NativeOps)
//!   contract (throw/uncertain map to `Err`, explicit refusal to
//!   `Ok(false)`, and only a fresh proven read settles Applied upstream).
//!
//! Mockable seam: [`NativePrimitives`] carries every native interaction as a
//! plain function pointer defaulting to the real implementation. Unit tests
//! override individual pointers with scripted fakes while keeping the rest
//! production, so setter lies, partial hide/reveal, identity drift,
//! fullscreen/hidden holds, and racing invalidation are proven offline
//! against this exact type. The defaults are the auditable call sites.
//!
//! Observed workspace/view receipts are now core-owned from the capture's
//! fresh window and visibility facts, never from echoed desire. Unknown stays
//! unknown so the core retains pending flights instead of settling on a guess.

#[cfg(test)]
use super::world_diff::StateWrite;
use super::world_diff::{IntentStorage, NativeOps};
use crate::product_hide::sys::{
    BatchHideContext, BatchHideOutcome, BatchHideRequest, BatchRevealContext, BatchRevealOutcome,
    BatchRevealRequest, VisibilityPostTrace,
};

/// Trace-only native hide-claim lane: the world actuator's post sink arms
/// the executed-post record; `None` runs the identical native effect
/// untraced.
pub(super) type HideClaimFn = fn(
    &LedgerStore,
    &ProcessIdentity,
    &WindowIdentity,
    &Path,
    Option<&mut VisibilityPostTrace>,
) -> Result<WindowIdentity, String>;
/// Trace-only native reveal-claim lane (see [`HideClaimFn`]).
pub(super) type RevealClaimFn = fn(
    &LedgerStore,
    &ProcessIdentity,
    &WindowIdentity,
    bool,
    Option<&mut VisibilityPostTrace>,
) -> Result<Revealed, String>;
/// Durable batch hide lane: one phase call over per-item-mode requests
/// (see [`BatchHideRequest`]); the context carries the shared gate,
/// waiter, and trace sink. Results are indexed to the requests.
pub(super) type BatchHideClaimsFn = fn(
    &LedgerStore,
    &ProcessIdentity,
    &[BatchHideRequest],
    BatchHideContext<'_>,
) -> Vec<BatchHideOutcome>;
/// Durable batch reveal lane: one phase call over per-claim requests;
/// the context carries the shared mode, gate, waiter, and trace sink.
pub(super) type BatchRevealClaimsFn = fn(
    &LedgerStore,
    &ProcessIdentity,
    &[BatchRevealRequest],
    BatchRevealContext<'_>,
) -> Vec<BatchRevealOutcome>;
use super::visibility_diag::RevealRecord;
use super::{HiddenRecord, MonitorArea, ObservedWindow, ScopeHostChild, TokenMap};
use crate::model::{ProcessIdentity, WindowIdentity};
use crate::native_guards::WindowKey;
use crate::storage::LedgerStore;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use tiler_core::geometry::Rect;

#[path = "world_native_frame.rs"]
mod frame;

#[path = "world_native_defaults.rs"]
mod defaults;

#[path = "world_native_actuator.rs"]
mod actuator;

#[path = "world_native_actuator_batch.rs"]
mod actuator_batch;

#[path = "world_native_ops.rs"]
mod ops;

/// Outcome classes for one hide admission, mirroring the hide-effect
/// admission fences without the owner borrow: scope,
/// hosted child, visible lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AdmitOutcome {
    OriginVanished,
    Uncertain,
    IdentityChanged,
    Refused,
}

/// Map one committed hide/reveal attempt onto the [`NativeOps`] contract:
/// success stays success, explicit refusal (`Refused`, vanished origin)
/// is `Ok(false)` so the diff can settle proven refusal, and torn state
/// (`Uncertain`, identity drift) is ambiguous (`Err`) so the operation
/// arms at-most-once instead of repeating.
fn settle_commit(result: Result<(), AdmitOutcome>) -> Result<bool, ()> {
    match result {
        Ok(()) => Ok(true),
        Err(AdmitOutcome::Refused) | Err(AdmitOutcome::OriginVanished) => Ok(false),
        Err(AdmitOutcome::Uncertain) | Err(AdmitOutcome::IdentityChanged) => Err(()),
    }
}

/// Scriptable result of one reveal post: shown (or already visible, proof
/// decides) versus a verifiably gone window whose claim retires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Revealed {
    Shown,
    Retired,
}

/// Every native interaction behind [`LiveNative`], as plain function
/// pointers. Defaults are the real implementations (see `real_*` in `defaults`);
/// tests override individual lanes with scripted fakes.
#[derive(Clone, Copy)]
pub(super) struct NativePrimitives {
    pub observe:
        fn(u64, &ProcessIdentity, &[Rect], &mut TokenMap) -> Result<ObservedWindow, ObserveError>,
    pub window_pid: fn(u64) -> u32,
    /// Live shell-window handle (`GetShellWindow`); `0` when unavailable.
    /// Read fresh per desktop-proof attempt, never cached.
    pub shell_window: fn() -> u64,
    /// Expected system shell executable path derived from the trusted
    /// native Windows directory (`FOLDERID_Windows`, never `WINDIR`);
    /// `None` when unreadable (fail closed).
    pub system_shell_path: fn() -> Option<String>,
    pub is_visible: fn(u64) -> bool,
    pub is_iconic: fn(u64) -> bool,
    pub set_outer: fn(u64, Rect) -> bool,
    pub foreground: fn() -> u64,
    pub focus: fn(u64) -> bool,
    pub member_tag: fn(u64) -> Option<String>,
    pub hook_pending: fn() -> bool,
    /// Live cursor read in adapter units (`None` when unreadable).
    /// The warp path skips its write when already at the target.
    pub read_cursor: fn() -> Option<(i32, i32)>,
    /// Mechanical cursor warp: one position setter, no input synthesis,
    /// no click, no wait. True is setter success (the caller re-reads;
    /// success alone never proves arrival).
    pub warp_cursor: fn(i32, i32) -> bool,
    /// Live window DPI in physical pixels per inch (`None` when unreadable,
    /// never guessed). Cross-monitor writes can change this under the call;
    /// the frame path re-bases once through it instead of pinning a clamp.
    pub dpi: fn(u64) -> Option<u32>,
    pub process_identity: fn(u64) -> Option<ProcessIdentity>,
    pub read_topmost: fn(u64) -> Option<bool>,
    /// Topmost-band setter for the `above` state lane. True is setter
    /// acceptance; the lane re-reads before claiming the band.
    pub set_topmost: fn(u64, bool) -> bool,
    pub admit: fn(
        u64,
        &ProcessIdentity,
        &ProcessIdentity,
        &str,
        bool,
    ) -> Result<WindowIdentity, AdmitOutcome>,
    pub hide_claim: HideClaimFn,
    pub reveal_claim: RevealClaimFn,
    /// Pump-free nonactivating reveal for remembered-focus pure views.
    /// No-effect and no-memory switches never take this lane. The sink
    /// carries the actual executed post record when the caller arms trace;
    /// `None` keeps the untraced behavior exactly.
    pub reveal_claim_na: RevealClaimFn,
    /// Durable phase-batch lanes (single ledger phase per call). The
    /// combined and staged visibility paths drive these; the serial
    /// lanes above remain for the independent membership lane.
    pub batch_hide_claims: BatchHideClaimsFn,
    pub batch_reveal_claims: BatchRevealClaimsFn,
    /// Live move/size modal-loop probe for one HWND's thread.
    /// `None` when unreadable (fail closed).
    pub move_size: fn(u64) -> Option<bool>,
    /// Fresh facts read of a hidden window, bypassing only the visible
    /// gate. The caller proves the exact owned committed hidden claim
    /// first (ledger plus identity/lifetime gates); this lane only reads.
    pub observe_hidden:
        fn(u64, &ProcessIdentity, &[Rect], &mut TokenMap) -> Result<ObservedWindow, ObserveError>,
}

/// Erased observation failure: the production actuator only needs to know
/// the window did not freshly observe (hold narrowly). Identity-bearing
/// `Known` failures still carry no frame, so both lanes hold identically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ObserveError {
    Unknown,
}

/// Gate-time attribution for one [`LiveNative::focus_write_vetoed`] veto:
/// the decided outcome plus the decision reads that decided it. Stored
/// only on a traced veto (trace-armed veto-only); passes and off-trace
/// calls store nothing and allocate nothing. The refusal diagnostic
/// replays it with no new native probe. Never a behavior input: the veto
/// boolean already decided before this is read.
#[derive(Debug, Clone, Default)]
struct FocusWriteVetoDetail {
    /// Gate-time foreground HWND relation from the veto's own sample:
    /// `none` (no foreground), `target` (already the write target),
    /// `other`. Distinct from the later post-veto helper sample.
    gate_identity: &'static str,
    /// Coarse veto class: `readable-fullscreen` (readable
    /// captionless-fullscreen foreground), `unreadable` (vetoed without
    /// validating as the same-pass hidden departure), `hidden-departure`
    /// (vetoed after the foreground matched the known same-pass hidden
    /// departure).
    kind: &'static str,
    /// Visible-lane readability of the gate-time sample.
    readable: bool,
    /// Gate-time foreground facts when read (visible read, or the hidden
    /// read inside the departure lane); `None` when unread.
    shell: Option<bool>,
    fullscreen: Option<bool>,
    /// Visible-read facts on the readable lane; otherwise the existing
    /// entry `is_visible` decision, not a later hidden-read fact.
    visible: Option<bool>,
    /// Foreground executable basename only, never a full path.
    exe: Option<String>,
}

/// Foreground executable basename for trace detail: the file name only,
/// never a full path or any other identity content.
fn exe_basename(exe_path: &str) -> Option<String> {
    std::path::Path::new(exe_path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}

/// Proven exact-desktop foreground for one selection-arrival focus call:
/// the shell handle plus the shell process identity live-proven at the
/// gate. The pre-actuation recheck requires a fresh proof equal to this one
/// before the setter runs; any drift refuses.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DesktopProof {
    fg: u64,
    pid: u32,
    creation: String,
}

/// Production native actuator over the world-route diff.
///
/// Holds the exact owner pieces the diff needs: shared identity/lifetime
/// tables, the mutable mechanical caches (updated only at claim commit,
/// never on desire), and the environment (owner identity, monitor fulls,
/// ledger, stable dir, gesture set). The reverse
/// token map is snapshotted at construction; generation rotation rebuilds
/// the actuator, so stale tokens can never address a recycled lifetime.
///
/// Policy authority is the core reply alone: logical homing, rings, and
/// views arrive as owned core projections cloned per pass (never a second
/// policy, never a legacy table read). The mechanical device-to-wire map
/// resolves outputs; hidden membership is the hide-claim ledger only.
pub(super) struct LiveNative<'a> {
    pub me: &'a ProcessIdentity,
    pub fulls: &'a [Rect],
    pub tokens: TokenMap,
    pub output_tokens: &'a HashMap<String, String>,
    /// Desired logical homing per Engine token (post-command core target).
    /// Read-only policy target for this pass, never proof.
    pub core_homing: HashMap<String, (String, String)>,
    /// Desired logical rings per output (core target side).
    pub core_rings: HashMap<String, Vec<String>>,
    /// Desired logical views per output (core target side).
    pub core_views: HashMap<String, String>,
    /// Desired visible frames per Engine token (core target side) for
    /// tiled rows only. Actuation TARGET only, never proof: the frame
    /// write runs inside `move_membership` under the same gates as
    /// `write_frame`, and only an exact fresh readback proves arrival.
    /// Membership-only lanes (floats/sticky/overlays) carry no entry
    /// and preserve the physical frame.
    pub desired_frames: HashMap<String, Rect>,
    /// Live monitor areas for screen-affinity arrival proof (device
    /// order, same source as capture). Arrival on a cross-output target
    /// requires the live frame to sit on the desired output.
    pub areas: Vec<MonitorArea>,
    /// Retained actually applied native receipt state (proven homes/views).
    /// Keyed logical home/view but only updated after exact production
    /// readback proof; never a second policy owner.
    pub proven_homing: HashMap<String, (String, String)>,
    /// Retained actually applied views per output (proven only).
    pub proven_views: HashMap<String, String>,
    pub member_tags: &'a BTreeMap<WindowKey, String>,
    pub member_identity: &'a BTreeMap<WindowKey, ProcessIdentity>,
    /// Opaque member token per lifetime: the same map the caller passes to
    /// `assemble` (stored for reveal-diagnostic token naming; not a second
    /// key owner).
    pub member_tokens: &'a BTreeMap<WindowKey, String>,
    pub hidden_claims: &'a mut BTreeMap<WindowKey, HiddenRecord>,
    /// Hide-commit snapshot seeds drained by the owner tick after apply:
    /// exact-lifetime freshly proven physical frames read before the hide
    /// post made them unreadable. The tick routes each seed into the
    /// tile/float snapshot cache under the same lane row assembly uses, so
    /// the next hidden report stages the proven frame instead of the
    /// pre-write slot.
    pub hidden_seeds: Vec<(WindowKey, Rect)>,
    /// Genuine hidden-claim reveals actuated this pass, in call order. The
    /// owner tick drains them into production `workspace-reveal` rows so a
    /// real hide→show transition is observable; an absent claim records
    /// nothing (no setter, no row). Never a behavior input.
    reveals: Vec<RevealRecord>,
    /// Same-pass nonactivating departure hidden by this actuator instance:
    /// the entry foreground when the nonactivating view switch started,
    /// kept only when its hide committed and it still read invisible. The
    /// focus lane reads hidden facts only for this exact key; a stale
    /// hidden claim from a prior pass never matches because a fresh
    /// `assemble` starts with `None`.
    na_hidden_departure: Option<(WindowKey, ProcessIdentity)>,
    /// Gate-time attribution from the last [`Self::focus_write_vetoed`]
    /// veto (see [`FocusWriteVetoDetail`]): stored only on a traced veto,
    /// `None` on passes and off-trace calls. Reset at each
    /// `focus_window_traced` entry so a stale pass never leaks into
    /// another gate's refusal row; consumed only for the
    /// `focus-write-veto` refusal detail.
    focus_veto_detail: Option<FocusWriteVetoDetail>,
    /// Synchronous arm for the dispatch immediately around the current
    /// [`NativeOps::focus_window_traced_selected`] call (see that lane):
    /// true only for a core-derived explicit-command selection request with
    /// a frozen after_shown scope. Never set on observation ticks, unbound
    /// calls, or other effects; always cleared before return.
    selection_arrival_armed: bool,
    /// Gate-time exact-desktop proof for the current
    /// [`Self::focus_window_traced`] call when the foreground-fullscreen
    /// veto passed through the selection-arrival exception. Reset at each
    /// call entry; the pre-actuation recheck requires a fresh equal proof.
    desktop_proof: Option<DesktopProof>,
    pub intent_storage: &'a BTreeMap<WindowKey, IntentStorage>,
    pub scope: &'a [String],
    pub scope_hosts: &'a [ScopeHostChild],
    pub store: &'a LedgerStore,
    pub dir: &'a Path,
    pub active: &'a HashSet<u64>,
    pub token_key: HashMap<String, WindowKey>,
    pub prims: NativePrimitives,
    /// Diagnostics trace switch (see `NativeOps::set_diagnostics_trace`):
    /// armed by the owner before each apply. Gates the pre-call GUI read
    /// and `gui_focus_of` (no native `GetGUIThreadInfo` while false), and
    /// the visibility-post sink below (no post record while false).
    /// Never a behavior input: vetos and fences ignore it.
    trace: bool,
    /// Trace-only executed visibility posts this pass (actual host API at
    /// the native post site, not the configured lane). Drained by
    /// [`NativeOps::take_visibility_posts`] into the pass stats with an
    /// honest omitted count. Empty unless trace is armed.
    vis_posts: VisibilityPostTrace,
    /// Side-pump waiter seam for the durable batch lanes: the real
    /// per-run visibility sink, installed by the production tick sites
    /// after assembly and detached at teardown. `None` runs the batch
    /// hookless (prompt snapshot loop only). Never pumps or promotes
    /// anything itself; the batch only reads its generation and waits.
    pub vis_waiter: Option<std::sync::Arc<dyn crate::product_hide::sys::BatchVisibilityWaiter>>,
    /// Trace-only executed geometry setter calls this pass (actual
    /// `set_outer` at the frame-write site). Drained by
    /// [`NativeOps::take_frame_posts`] into the pass stats with an honest
    /// omitted count. Empty unless trace is armed.
    frame_posts: Vec<super::world_diff::FramePostDiag>,
    frame_post_total: usize,
}

impl<'a> LiveNative<'a> {
    /// Assemble from disjoint owner borrows. The caller keeps `&mut
    /// WorldOwner` alongside: every reference below borrows a different
    /// field, never the whole loop. Core projections arrive as owned clones
    /// of the last applied reply (homing, rings, views): read-only policy
    /// facts for this pass, never a legacy table. `desired_frames` carries
    /// the reply's tiled effective frames as write targets only; `areas`
    /// carries the live monitor areas for affinity proof.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn assemble(
        me: &'a ProcessIdentity,
        fulls: &'a [Rect],
        output_tokens: &'a HashMap<String, String>,
        core_homing: HashMap<String, (String, String)>,
        core_rings: HashMap<String, Vec<String>>,
        core_views: HashMap<String, String>,
        desired_frames: HashMap<String, Rect>,
        areas: Vec<MonitorArea>,
        proven_homing: HashMap<String, (String, String)>,
        proven_views: HashMap<String, String>,
        member_tokens: &'a BTreeMap<WindowKey, String>,
        member_tags: &'a BTreeMap<WindowKey, String>,
        member_identity: &'a BTreeMap<WindowKey, ProcessIdentity>,
        hidden_claims: &'a mut BTreeMap<WindowKey, HiddenRecord>,
        intent_storage: &'a BTreeMap<WindowKey, IntentStorage>,
        scope: &'a [String],
        scope_hosts: &'a [ScopeHostChild],
        store: &'a LedgerStore,
        dir: &'a Path,
        active: &'a HashSet<u64>,
        prims: NativePrimitives,
    ) -> Self {
        let token_key: HashMap<String, WindowKey> = member_tokens
            .iter()
            .map(|(key, token)| (token.clone(), key.clone()))
            .collect();
        Self {
            me,
            fulls,
            tokens: TokenMap::default(),
            output_tokens,
            core_homing,
            core_rings,
            core_views,
            proven_homing,
            proven_views,
            member_tags,
            member_identity,
            member_tokens,
            hidden_claims,
            na_hidden_departure: None,
            focus_veto_detail: None,
            selection_arrival_armed: false,
            desktop_proof: None,
            intent_storage,
            scope,
            scope_hosts,
            store,
            dir,
            active,
            token_key,
            prims,
            trace: false,
            vis_posts: VisibilityPostTrace::default(),
            vis_waiter: None,
            frame_posts: Vec::new(),
            frame_post_total: 0,
            desired_frames,
            areas,
            hidden_seeds: Vec::new(),
            reveals: Vec::new(),
        }
    }

    /// Drain hide-commit snapshot seeds for the owner tick: exact-lifetime
    /// freshly proven frames, oldest first.
    pub(super) fn take_hidden_seeds(&mut self) -> Vec<(WindowKey, Rect)> {
        std::mem::take(&mut self.hidden_seeds)
    }

    /// Drain the genuine hidden-claim reveals actuated this pass (oldest
    /// first) so the owner tick can emit production `workspace-reveal` rows.
    pub(super) fn take_reveals(&mut self) -> Vec<RevealRecord> {
        std::mem::take(&mut self.reveals)
    }
}

/// Drain hide-commit seeds into the owner snapshot caches. Each seed lands
/// in the tile or float cache under the same lane row assembly uses, keyed
/// by the exact member lifetime: a recycled HWND (different key) matches
/// nothing and seeds nothing. Unreadable-at-hide members carry no seed and
/// keep the existing fallback.
pub(super) fn apply_hidden_seeds(
    seeds: Vec<(WindowKey, Rect)>,
    member_tokens: &BTreeMap<WindowKey, String>,
    member_rects: &mut HashMap<String, Rect>,
    float_rects: &mut HashMap<String, Rect>,
    is_float: impl Fn(&WindowKey) -> bool,
) {
    for (key, frame) in seeds {
        let Some(token) = member_tokens.get(&key) else {
            continue;
        };
        if is_float(&key) {
            float_rects.insert(token.clone(), frame);
        } else {
            member_rects.insert(token.clone(), frame);
        }
    }
}

/// Read the slot only for the caller's exact, tagged member lifetime.
pub(super) fn intent_storage_of(key: &WindowKey, tag: &str) -> Option<IntentStorage> {
    slot_storage(crate::product_hide::sys::read_intent_slot_for(key, tag))
}

/// A verified absent property is empty; an unverified read stays unknown.
fn slot_storage(slot: Option<Option<IntentStorage>>) -> Option<IntentStorage> {
    Some(slot?.unwrap_or_default())
}

impl<'a> LiveNative<'a> {
    /// Changed-homing arrival for one reply row under the same gates as
    /// `desired_arrival`, but against the row's own target instead of the
    /// core projection (the two agree post-delivery; the row additionally
    /// carries the effective frame). Tiled rows require the exact live
    /// frame on the row output; membership-only rows (floating, no
    /// frame) require the proven view to name the row workspace.
    /// Iconic rows prove logical membership only, not frame or view arrival; sticky rows read through.
    fn arrival_proven_for_row(
        &mut self,
        key: &WindowKey,
        token: &str,
        row: &tiler_core::world_report::WindowDesire,
    ) -> bool {
        if (self.prims.is_iconic)(key.hwnd) {
            return true;
        }
        let hidden = self.committed_hidden(key);
        let visible = (self.prims.is_visible)(key.hwnd);
        let expected = self.expected_visible(key, &(row.output.0.clone(), row.workspace.clone()));
        if hidden {
            return !visible && !expected;
        }
        if visible != expected {
            return false;
        }
        if !visible {
            return false;
        }
        if self.sticky_of(key) {
            return true;
        }
        if !row.floating {
            // Tiled rows: exact frame when published, else affinity plus
            // the proven view. Plain visibility never proves cross-output
            // arrival (membership-only lanes prove through the screen plus
            // the view batch; core publishes placements for cross-output
            // migration members).
            if let Some(target) = row.effective_frame {
                let Some(live) = self.read_frame(token) else {
                    return false;
                };
                return live == target
                    && self.affinity_of(&live).as_deref() == Some(row.output.0.as_str());
            }
            let Some(live) = self.read_frame(token) else {
                return false;
            };
            if self.affinity_of(&live).as_deref() != Some(row.output.0.as_str()) {
                return false;
            }
        }
        self.read_view(&row.output.0).as_deref() == Some(row.workspace.as_str())
    }

    /// Post-apply proven receipt snapshot: desired values only where live
    /// native evidence proves arrival. For each reply row, the desired
    /// homing stores only when identity/lifetime/scope/hosted gates pass and
    /// either the proven prior already names the same home with matching
    /// live visibility (re-proof), or the exact arrival evidence proves a
    /// changed home (tiled: exact target frame on the target output;
    /// membership-only: proven view; hidden: ledger plus invisibility).
    /// For each reply output, the desired view stores only when `read_view`
    /// proves it (full entering/leaving visibility plus gates, explicit
    /// batch proof when empty). Never wholesale desire: unproven entries
    /// stay absent so the caller retains prior receipts.
    pub(super) fn receipt_updates(
        &mut self,
        reply: &tiler_core::world_report::WorldReplyV4,
    ) -> (HashMap<String, (String, String)>, HashMap<String, String>) {
        let mut homing = HashMap::new();
        for row in &reply.windows {
            let token = row.lifetime.0.as_str();
            let Some(key) = self.key_of(token) else {
                continue;
            };
            let Some(expected) = self.member_identity.get(&key).cloned() else {
                continue;
            };
            if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
                continue;
            }
            if !crate::tiling::scope_allows(self.scope, &expected.exe_path) {
                continue;
            }
            if !super::inspection::hosted_gate_allows(
                &expected.exe_path,
                key.hwnd,
                expected.pid,
                self.scope_hosts,
            ) {
                continue;
            }
            // Re-proof plus exact arrival: an unchanged homing re-proves
            // through visibility, while a changed homing proves only
            // through the same exact evidence the transfer effect
            // required (full identity/lifetime/scope gates above plus,
            // for tiled rows, the exact target frame on the target
            // output, else the proven view). Visibility alone never
            // names a changed workspace, so a bare visible match without
            // frame/view proof still holds. The caller merges changed
            // homing from applied-transfer evidence with independent
            // revalidation; this snapshot additionally records arrivals
            // the effect already landed so the next capture echoes them.
            let prior_matches = self
                .proven_homing
                .get(token)
                .is_some_and(|(out, ws)| out == &row.output.0 && ws == &row.workspace);
            if !prior_matches && !self.arrival_proven_for_row(&key, token, row) {
                continue;
            }
            if (self.prims.is_iconic)(key.hwnd) {
                homing.insert(
                    token.to_owned(),
                    (row.output.0.clone(), row.workspace.clone()),
                );
                continue;
            }
            let expected_visible = if self.sticky_of(&key) {
                true
            } else {
                self.core_views
                    .get(row.output.0.as_str())
                    .is_some_and(|view| view == &row.workspace)
            };
            let live_visible = (self.prims.is_visible)(key.hwnd);
            // A marked claim on a visibly shown member leaves its
            // outstanding hide post free to land underneath this proof, so
            // visibility alone never settles shown homing for it; the
            // negative (hidden) proof stays untouched. The claim lookup
            // runs only on a matching shown pair, so hidden and mismatch
            // rows pay nothing for it.
            if live_visible == expected_visible
                && !(live_visible
                    && self
                        .hidden_claims
                        .get(&key)
                        .is_some_and(|record| record.claim.hide_uncertain))
            {
                homing.insert(
                    token.to_owned(),
                    (row.output.0.clone(), row.workspace.clone()),
                );
            }
        }
        let mut views = HashMap::new();
        for output in &reply.outputs {
            let wire = output.output.0.as_str();
            let Some(view) = output.logical_view.clone() else {
                continue;
            };
            if self.read_view(wire).as_deref() == Some(view.as_str()) {
                views.insert(wire.to_owned(), view);
            }
        }
        (homing, views)
    }
}

#[cfg(test)]
#[path = "world_native_tests.rs"]
mod world_native_tests;

/// Offline R12 native-lane coverage: the durable `above` preimage survives a
/// failed release, and fullscreen enter refuses an output with no matching
/// area before any native call. Both seams take the native effect as a
/// closure so production ordering runs unchanged without a live window.
#[cfg(test)]
mod r12_native_tests {
    use super::super::above_preimage::{self, AbovePreimage};
    use super::ops::{enter_fullscreen_at, enter_fullscreen_for_frame, release_above};
    use super::*;
    use std::path::PathBuf;

    const TAG: &str = "abcdef0123456789";

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omnitiler-r12-native-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn key(hwnd: u64) -> WindowKey {
        WindowKey {
            hwnd,
            pid: 4242,
            creation: "proc-creation".to_owned(),
        }
    }

    fn area(device: &str, x: i32, y: i32, w: i32, h: i32) -> MonitorArea {
        let full = Rect { x, y, w, h };
        MonitorArea {
            device: device.to_owned(),
            work: full,
            full,
            dpi: 96,
        }
    }

    #[test]
    fn failed_above_release_reports_threw_and_keeps_preimage() {
        let dir = temp_dir("above-fail");
        let key = key(0x4001);
        let row = AbovePreimage::new(key.hwnd, key.pid, &key.creation, TAG, false, "session-1")
            .expect("row builds");
        above_preimage::persist(&dir, &row).expect("preimage persists");

        let mut calls = 0;
        let result = release_above(
            &dir,
            &key,
            TAG,
            |prior| {
                calls += 1;
                assert!(!prior, "acquisition only owns a prior-false band");
                false
            },
            || panic!("failed setter must not attempt retirement"),
        );
        assert_eq!(result, StateWrite::Threw);
        assert_eq!(calls, 1, "exactly one restore attempt");
        let kept = above_preimage::load(&dir, key.hwnd, key.pid, &key.creation, TAG)
            .expect("failed release keeps the durable preimage loadable");
        assert_eq!(kept, row);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verified_above_release_clears_preimage() {
        let dir = temp_dir("above-ok");
        let key = key(0x4002);
        let row = AbovePreimage::new(key.hwnd, key.pid, &key.creation, TAG, false, "session-1")
            .expect("row builds");
        above_preimage::persist(&dir, &row).expect("preimage persists");

        let result = release_above(
            &dir,
            &key,
            TAG,
            |prior| {
                assert!(!prior);
                true
            },
            || Some(false),
        );
        assert_eq!(result, StateWrite::Called(true));
        assert_eq!(
            above_preimage::load(&dir, key.hwnd, key.pid, &key.creation, TAG),
            None,
            "verified restore clears the owned row"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn accepted_above_release_keeps_preimage_without_verified_post_band() {
        let dir = temp_dir("above-pending");
        let key = key(0x4004);
        let row = AbovePreimage::new(key.hwnd, key.pid, &key.creation, TAG, false, "session-1")
            .expect("row builds");
        above_preimage::persist(&dir, &row).expect("preimage persists");
        for readback in [None, Some(true)] {
            let result = release_above(&dir, &key, TAG, |prior| !prior, || readback);
            assert_eq!(result, StateWrite::Called(true));
            assert_eq!(
                above_preimage::load(&dir, key.hwnd, key.pid, &key.creation, TAG),
                Some(row.clone()),
                "setter acceptance does not establish the prior band"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn above_release_without_owned_row_never_calls_native() {
        let dir = temp_dir("above-none");
        let key = key(0x4003);
        let result = release_above(
            &dir,
            &key,
            TAG,
            |_| panic!("no native restore without an owned preimage"),
            || panic!("no readback without a restore"),
        );
        assert_eq!(result, StateWrite::NotAttempted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fullscreen_enter_refuses_unknown_output_without_native_call() {
        let areas = vec![area("\\\\.\\DISPLAY1", 0, 0, 1920, 1080)];
        let mut called = false;
        let result = enter_fullscreen_at(&areas, "\\\\.\\DISPLAY9", |_| {
            called = true;
            StateWrite::Called(true)
        });
        assert_eq!(result, None);
        assert!(!called, "unknown output never reaches enter_fullscreen");

        // No observed area means the frame-derived output has no anchor.
        let mut called = false;
        let result = enter_fullscreen_for_frame(
            &[],
            &Rect {
                x: 0,
                y: 0,
                w: 100,
                h: 100,
            },
            |_| {
                called = true;
                StateWrite::Called(true)
            },
        );
        assert_eq!(result, None);
        assert!(!called, "empty topology never falls back to a screen");

        let result = enter_fullscreen_for_frame(
            &areas,
            &Rect {
                x: 1920,
                y: 0,
                w: 100,
                h: 100,
            },
            |_| panic!("edge contact cannot select a fullscreen output"),
        );
        assert_eq!(result, None);
    }

    #[test]
    fn fullscreen_enter_uses_the_frame_outputs_exact_area() {
        let areas = vec![
            area("\\\\.\\DISPLAY1", 0, 0, 800, 600),
            area("\\\\.\\DISPLAY2", 800, 0, 800, 600),
        ];
        let mut got = None;
        let result = enter_fullscreen_for_frame(
            &areas,
            &Rect {
                x: 900,
                y: 100,
                w: 100,
                h: 100,
            },
            |full| {
                got = Some(full);
                StateWrite::Called(true)
            },
        );
        assert_eq!(result, Some(StateWrite::Called(true)));
        assert_eq!(
            got,
            Some(Rect {
                x: 800,
                y: 0,
                w: 800,
                h: 600
            })
        );
    }

    #[test]
    fn corrupt_intent_slot_reads_unknown_not_default() {
        assert_eq!(slot_storage(None), None);
        assert_ne!(
            slot_storage(None),
            Some(IntentStorage::default()),
            "a corrupt/foreign slot is unknown, never canonical absence"
        );
        assert_eq!(
            slot_storage(Some(None)),
            Some(IntentStorage::default()),
            "an absent slot is canonical no-intent"
        );
        let storage = IntentStorage {
            sticky_prior: Some(true),
            float: Some(true),
        };
        assert_eq!(slot_storage(Some(Some(storage))), Some(storage));
    }
}
