//! Native proof/mutation boundary (`NativeOps`), the packed intent
//! storage and state-write vocabulary, foreground identities, and the
//! in-memory fake used by offline tests.

#[cfg(test)]
use super::super::MonitorArea;
#[cfg(test)]
use super::focus_diag::FOCUS_SETTER_API;
use super::focus_diag::{FocusCallDiag, GuiFocusState};
#[cfg(test)]
use super::fresh::FreshHost;
use super::fresh::FreshWindow;
#[cfg(test)]
use std::collections::{HashMap, HashSet};
use tiler_core::geometry::Rect;
use tiler_core::intent_data::IntentData;
use tiler_core::world_report::StateProperty;

/// The two independent v1 intent choices stored in the packed native slot.
/// Both absent is the canonical empty slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct IntentStorage {
    pub(crate) sticky_prior: Option<bool>,
    pub(crate) float: Option<bool>,
}

/// One hide-phase item: the window token plus whether this departure
/// was authorized to relinquish its own live foreground
/// (`ReleaseForeground`) and whether it rides fallback authority
/// (no proven foreground owns the hide). The implementor samples the
/// entry foreground once for ordering, posts release items that
/// still own it last, and rechecks the fullscreen-foreground veto
/// for fallback items immediately before the actual post; results
/// are indexed to the input order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct HideBatchItem {
    pub token: String,
    pub release_foreground: bool,
    pub fallback: bool,
}
impl IntentStorage {
    pub(in super::super) fn from_data(data: Option<IntentData>) -> Self {
        data.map_or_else(Self::default, |data| Self {
            sticky_prior: data.sticky_prior,
            float: data.float,
        })
    }

    pub(in super::super) fn to_data(self) -> Option<IntentData> {
        (self != Self::default()).then(|| IntentData::new(self.float, self.sticky_prior))
    }

    pub(in super::super) fn is_floating(self) -> bool {
        self.sticky_prior.is_some() || self.float == Some(true)
    }

    /// Sticky controls the current placement without erasing the explicit lane.
    pub(in super::super) fn is_tiled(self) -> bool {
        self.sticky_prior.is_none() && self.float == Some(false)
    }
}

/// Mechanical shape of one state actuation attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum StateWrite {
    /// No native call ran: the live property or the durable preimage was
    /// unreadable/unwritable, so the target holds with no evidence.
    NotAttempted,
    /// Exactly one native call ran and reported acceptance (`true`) or an
    /// explicit refusal (`false`).
    Called(bool),
    /// Throwing or ambiguous native call.
    Threw,
}

/// Foreground identity for the remembered-focus guard: HWND plus PID plus
/// process creation. Recycled HWNDs and changed foreign windows compare
/// unequal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct ForegroundIdentity {
    pub hwnd: u64,
    pub pid: u32,
    pub creation: String,
}

/// Foreground state for the remembered-focus guard: `Unknown` (unreadable,
/// fail closed) is distinct from `None` (verifiably no foreground).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) enum ForegroundState {
    None,
    Unknown,
    Known(ForegroundIdentity),
}

/// Batch settle error: `Failed` is the old ambiguous `Err(())`;
/// `Interrupted` is a pre-post hook interruption (no post ran).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum BatchVisibilityError {
    Failed,
    Interrupted,
}

/// Native proof/mutation boundary. Reads are fresh re-reads, never cached
/// observations; writes return `Ok(true)` accepted, `Ok(false)` explicit
/// refusal, `Err(())` throw/ambiguous (may have executed). Occupant,
/// visibility, and enumeration reads are always live: the facade keeps no
/// cache of them, so removal rechecks observe racing host changes.
///
/// Reads take `&mut self`: production reads advance a side observation map
/// and consume one-shot invalidation state, so even proofs are mutating.
/// Callers already hold the actuator mutably.
pub(in super::super) trait NativeOps {
    fn read_window(&mut self, token: &str) -> Option<FreshWindow>;
    fn read_frame(&mut self, token: &str) -> Option<Rect>;
    /// Live output affinity of the window's fresh frame through the
    /// adapter's wire token map. Never committed/desired homing: this is
    /// the observed screen the frame currently sits on (`None` when the
    /// frame or its device mapping is unreadable). Arrival brackets carry
    /// exactly this observed output.
    fn read_output_affinity(&mut self, token: &str) -> Option<String> {
        let _ = token;
        None
    }
    fn read_homing(&mut self, token: &str) -> Option<(String, String)>;
    fn read_view(&mut self, output: &str) -> Option<String>;
    fn is_foreground(&mut self, token: &str) -> bool;
    fn gesture_barrier(&mut self) -> bool;
    /// Live window DPI in physical pixels per inch (`None` when unreadable,
    /// never guessed). Read around each frame write so the core can tell an
    /// invalidated placement (changed basis, never a stable clamp) from an
    /// app-held size.
    fn read_dpi(&mut self, token: &str) -> Option<u32>;
    fn write_frame(&mut self, token: &str, rect: Rect) -> Result<bool, ()>;
    /// Membership actuation toward `(out, ws)` with the desired visible
    /// frame as an actuation TARGET only (`None` for membership-only
    /// rows such as floats/sticky/overlays, which carry no published
    /// frame). Cross-output tiled movers and sessionless migration members
    /// carry their core-owned placement here (translated and constrained
    /// to the destination work area); the adapter never guesses placement.
    /// The setter boolean is never proof: the caller re-reads exact
    /// homing/frame/visibility before settling Applied.
    fn move_membership(
        &mut self,
        token: &str,
        out: &str,
        ws: &str,
        frame: Option<Rect>,
    ) -> Result<bool, ()>;
    /// View-independent arrival proof for one migration member. The
    /// migration target view flips only after every member proves, so
    /// member proof must never wait for it: tiled arrivals prove through
    /// the core-published actuation frame landing on the target output,
    /// floats through their preserved frame (`baseline_frame`), always under full
    /// identity/lifetime/scope/visibility gates. The default holds (no
    /// proof); the production seam overrides. The setter boolean is never
    /// proof here either.
    fn migration_arrival_proven(
        &mut self,
        _token: &str,
        _out: &str,
        _ws: &str,
        _frame: Option<Rect>,
        _floating: bool,
        _baseline_frame: Option<Rect>,
    ) -> bool {
        false
    }
    fn switch_view(&mut self, output: &str, logical: &str) -> Result<bool, ()>;
    /// Nonactivating pure-view switch for a remembered-focus return. Same
    /// ledger and view proof as [`Self::switch_view`] but async
    /// `SetWindowPos` without pumping. Defaults to the pumped path.
    /// Only matching pure views use it; everything else stays pumped.
    fn switch_view_nonactivating(&mut self, output: &str, logical: &str) -> Result<bool, ()> {
        self.switch_view(output, logical)
    }
    /// Reveal a whole show phase through the committed hide-claim path
    /// in ONE phase call (the production wiring is the durable product
    /// batch; the item order is the agreed phase order). Results are
    /// indexed to the input tokens. `Ok(true)` means the claim
    /// operation committed (the caller re-reads visibility; setter
    /// success never proves), `Ok(false)` an explicit refusal/absent
    /// origin, and `Err(Failed)` a throwing/ambiguous call. Required, not
    /// defaulted: seams that cannot reveal must return per-item `Err`
    /// so the phase holds instead of inventing evidence.
    fn reveal_windows_batch(&mut self, tokens: &[&str]) -> Vec<Result<bool, BatchVisibilityError>>;
    /// Hide a whole depart phase through the committed hide-claim path
    /// in ONE phase call (the production wiring is the durable product
    /// batch with a per-item mode). Results are indexed to the input
    /// items. Preserve foreground unless an ungated departure may
    /// relinquish its own live foreground: the implementor resolves
    /// `release_foreground` against the foreground sampled once at
    /// phase entry and posts bystanders before that window inside the
    /// same phase. Same disposition shape as
    /// [`Self::reveal_windows_batch`].
    fn hide_windows_batch(
        &mut self,
        items: &[HideBatchItem],
    ) -> Vec<Result<bool, BatchVisibilityError>>;
    /// Whether the window's committed hide claim is still unconfirmed: the
    /// async hide post is outstanding and the window may yet read visible.
    /// The show lane holds its target while this is true and the window
    /// reads visible, so a late landing hide cannot strand a spent show
    /// row. The production seam answers from the retained claim's durable
    /// mark; the default reports no unconfirmed claim.
    fn hide_uncertain(&mut self, _token: &str) -> bool {
        false
    }
    /// Fallback authority is conditional on a fresh native foreground veto
    /// check immediately before the hide. Unsupported backends hold.
    fn fallback_hide_allowed(&mut self, _token: &str) -> bool {
        false
    }
    /// The managed window holding the live foreground under exact identity
    /// and lifetime proof, or `None` when the foreground is unknown,
    /// foreign, or unreadable. Exact managed `WindowId` only; never a bare
    /// HWND guess.
    fn foreground_managed(&mut self) -> Option<String> {
        None
    }
    /// Current foreground state (`Unknown` when unreadable: fail closed).
    /// Compared by HWND plus PID plus process creation, so a recycled HWND
    /// or a changed foreign window never equals the baseline.
    fn foreground_state(&mut self) -> ForegroundState {
        ForegroundState::Unknown
    }
    /// Resolve one drained `EVENT_SYSTEM_FOREGROUND` HWND to its live
    /// foreground identity (`Known` = readable HWND plus PID plus process
    /// creation; `None` for a null HWND; `Unknown` when unreadable, fail
    /// closed). Identity only, never causality: the caller matches it
    /// against the remembered in-flight target plus lifetime proof, and
    /// delivery-time snapshots never substitute for these live reads (a
    /// bare pid or tag alone never proves the full identity).
    fn foreground_identity_of(&mut self, hwnd: u64) -> ForegroundState {
        let _ = hwnd;
        ForegroundState::Unknown
    }
    /// Target GUI-thread focus at one moment: the owning thread plus its
    /// currently active and keyboard-focus windows. Read-only diagnostic
    /// input, never a gate: `Unknown` when unreadable (fail closed, stated
    /// as unknown, never guessed). The default reports unknown; the
    /// production seam reads `GetGUIThreadInfo`, offline fakes script it.
    fn gui_focus_of(&mut self, hwnd: u64) -> GuiFocusState {
        let _ = hwnd;
        GuiFocusState::Unknown
    }
    /// Trace-only switch for diagnostics reads: when false (default) the
    /// seam performs no diagnostic native reads (`gui_focus_of` reports
    /// `Unknown` without touching the OS). The owner sets this from its
    /// trace flag before each apply; offline fakes set it per test.
    fn set_diagnostics_trace(&mut self, _trace: bool) {}
    /// Whether diagnostics reads are armed (see [`Self::set_diagnostics_trace`]).
    fn diagnostics_trace(&self) -> bool {
        false
    }
    /// Adapter-dispatched focus attempt plus the actual per-native-call
    /// record: `primitive_called` tells whether the native setter ran,
    /// with its call/return stamps strictly around the primitive and the
    /// trace-gated pre-call GUI read. The default runs the plain setter
    /// and reports no primitive detail; the production seam overrides.
    fn focus_window_traced(&mut self, token: &str) -> (Result<bool, ()>, FocusCallDiag) {
        let outcome = self.focus_window(token);
        (outcome, FocusCallDiag::default())
    }
    /// Adapter-dispatched focus attempt for one exact retained focus
    /// request: the same record as [`Self::focus_window_traced`] plus the
    /// core-derived selection provenance (explicit command with a frozen
    /// `after_shown` scope) that gates the production exact-desktop
    /// fullscreen exception. The default ignores the flag (no exception);
    /// the production seam overrides. The diff always calls this (never
    /// the unbound form) for the retained focus request.
    fn focus_window_traced_selected(
        &mut self,
        token: &str,
        _selection_provenance: bool,
    ) -> (Result<bool, ()>, FocusCallDiag) {
        self.focus_window_traced(token)
    }
    fn focus_window(&mut self, token: &str) -> Result<bool, ()>;
    /// Trace-only executed visibility posts collected this pass (actual
    /// host API at the native hide/reveal post site, one row per executed
    /// post). Drained once per apply into the pass stats with an honest
    /// omitted count. The default reports none; the production seam drains
    /// its armed accumulator. Never a policy input.
    fn take_visibility_posts(
        &mut self,
    ) -> (Vec<crate::product_hide::sys::VisibilityPostDiag>, usize) {
        (Vec::new(), 0)
    }
    /// Trace-only shared batch attribution collected this pass: one
    /// poll note per batch phase (in batch order) plus the summed
    /// bulk ledger time, drained alongside
    /// [`Self::take_visibility_posts`] so the shared wait and ledger
    /// cost reach the log exactly once instead of being dropped or
    /// fabricated per row. The default reports none; the production
    /// seam drains its armed accumulator. Never a policy input.
    fn take_visibility_batch(&mut self) -> (Vec<crate::product_hide::sys::BatchPollNote>, u64) {
        (Vec::new(), 0)
    }
    /// Trace-only executed geometry settler calls collected this pass
    /// (actual `SetWindowPos` at the native frame-write site, one row per
    /// executed call). Drained into the pass stats with an honest omitted
    /// count, like [`Self::take_visibility_posts`]. The default reports
    /// none; the production seam drains its armed accumulator. Never a
    /// policy input.
    fn take_frame_posts(&mut self) -> (Vec<super::state::FramePostDiag>, usize) {
        (Vec::new(), 0)
    }
    /// Live cursor position in adapter units (same space as screen FULL
    /// rects and fact frames), `None` when unreadable. Read-only; the
    /// warp path below skips its write when already at the target.
    fn read_cursor(&mut self) -> Option<(i32, i32)>;
    /// Mechanical cursor warp toward `(x, y)`: one position setter with no
    /// input synthesis, no click, and no wait. `Ok(true)` is setter
    /// success (the caller re-reads; success alone never proves arrival),
    /// `Ok(false)` is an explicit native refusal, and `Err(())` is a
    /// throwing/ambiguous call. Game, lifetime, and focus vetoes live in
    /// the core pause plus the owner game lane, never here.
    fn move_cursor(&mut self, x: i32, y: i32) -> Result<bool, ()>;
    /// Host capability gate for the retained-warp lane. Production reads
    /// the declared host capabilities; the offline default refuses.
    fn warp_capable(&mut self) -> bool {
        false
    }
    /// Live cumulative raw-input pointer generation (`None` while the
    /// dedicated side thread has no successful registration for the current
    /// arm). Read-only; [`apply_world_reply`] re-reads it immediately before a
    /// warp setter to reject user motion since the request's baseline.
    fn pointer_activity(&mut self) -> Option<u64> {
        None
    }
    /// One external invalidation consumed per call: racing native input that
    /// arrived mid-apply. The facade polls this before every setter.
    fn poll_external_invalidation(&mut self) -> bool {
        false
    }

    /// Fresh native state value for one window property (`None` when
    /// unreadable, foreign, or the lifetime no longer proves). This is the
    /// immediate pre/post read around a state write, never a captured echo.
    /// The default is unreadable (fail closed).
    fn read_state(&mut self, token: &str, property: StateProperty) -> Option<bool> {
        let _ = (token, property);
        None
    }

    /// One native state actuation for the exact target. `NotAttempted` means
    /// no native call ran (unreadable prerequisite or a failed durable
    /// preimage), so the caller reports nothing; `Called` reports the one
    /// call's acceptance/refusal; `Threw` reports an ambiguous call. The
    /// default never calls native code.
    fn write_state(&mut self, token: &str, property: StateProperty, value: bool) -> StateWrite {
        let _ = (token, property, value);
        StateWrite::NotAttempted
    }

    /// Fresh durable marker storage for one exact lifetime (`None` when
    /// unreadable). Used to prove an intent reconcile is already equal (zero
    /// redundant writes).
    fn read_intent_storage(&mut self, token: &str) -> Option<IntentStorage> {
        let _ = token;
        None
    }

    /// Publish the canonical marker storage for one exact lifetime in one
    /// atomic step. `Ok(())` only after the storage reads back canonical;
    /// any failure keeps the previous storage and authorizes no dependent
    /// write. The default fails closed.
    fn write_intent_storage(&mut self, token: &str, data: Option<IntentData>) -> Result<(), ()> {
        let _ = (token, data);
        Err(())
    }
}

/// In-memory offline native. Seeded from a [`FreshHost`] baseline (windows
/// plus views); writes mutate the live maps so proof re-reads observe them.
#[derive(Debug, Default)]
#[cfg(test)]
pub(in super::super) struct FakeNative {
    pub(in super::super) windows: HashMap<String, FreshWindow>,
    pub(in super::super) views: HashMap<String, String>,
    /// Scripted live monitor areas for output-affinity reads (same wire
    /// device->output mapping as production). Empty means affinity is
    /// unreadable, never a guessed output.
    pub(in super::super) areas: Vec<MonitorArea>,
    pub(in super::super) foreground: Option<String>,
    pub(in super::super) gesture: bool,
    /// Tokens whose thread runs a move/size modal loop (offline stand-in
    /// for `GetGUIThreadInfo`).
    pub(in super::super) move_size: HashSet<String>,
    pub(in super::super) fail_frame: HashSet<String>,
    pub(in super::super) throw_frame: HashSet<String>,
    /// Setter accepts but the app holds its frame: the write reports
    /// success while the read-back still mismatches (native app-clamp
    /// lane input).
    pub(in super::super) clamp_frame: HashSet<String>,
    pub(in super::super) fail_membership: HashSet<String>,
    pub(in super::super) throw_membership: HashSet<String>,
    pub(in super::super) fail_view: HashSet<String>,
    pub(in super::super) throw_view: HashSet<String>,
    /// Per-window visibility dispositions for the offline lane. Reveal
    /// refusal/throw and hide refusal/throw map exactly to the setter's
    /// `Ok(false)`/`Err(())` results; a skipped reveal leaves the window
    /// hidden after an accepted call (partial-reveal input).
    pub(in super::super) fail_reveal: HashSet<String>,
    pub(in super::super) throw_reveal: HashSet<String>,
    pub(in super::super) fail_hide: HashSet<String>,
    /// An accepted hide can leave the window visible until a later sample.
    pub(in super::super) pending_hide: HashSet<String>,
    /// Tokens whose accepted hide timed out unconfirmed: the setter still
    /// reports success and commits the claim (`hidden = true`), but the
    /// window stays visible and the claim reads uncertain until
    /// [`FakeNative::land_deferred_hide`] lands the late post.
    pub(in super::super) uncertain_hide: HashSet<String>,
    pub(in super::super) throw_hide: HashSet<String>,
    pub(in super::super) skip_reveal: HashSet<String>,
    /// Tokens whose batch item settles as a pre-post hook interruption:
    /// no setter runs and the caller must not latch a row for the item.
    pub(in super::super) hook_interrupt_reveal: HashSet<String>,
    pub(in super::super) hook_interrupt_hide: HashSet<String>,
    /// Every per-window reveal/hide setter attempted, in order (vetoes and
    /// already-satisfied targets record nothing: no setter ran).
    pub(in super::super) reveal_calls: Vec<String>,
    pub(in super::super) hide_calls: Vec<String>,
    pub(in super::super) hide_release_foreground: Vec<String>,
    pub(in super::super) fail_focus: HashSet<String>,
    pub(in super::super) throw_focus: HashSet<String>,
    /// Native focus setters dispatched, in call order (proves zero-setter
    /// paths such as an already-foreground target record no call).
    pub(in super::super) focus_calls: Vec<String>,
    /// Scripted live cursor position (`None` = unreadable). Warp writes
    /// update it so re-reads observe the move, like the real position.
    pub(in super::super) cursor: Option<(i32, i32)>,
    /// Every warp write attempted, in order (already-there skips record
    /// nothing).
    pub(in super::super) warp_calls: Vec<(i32, i32)>,
    /// Warp setter dispositions for the offline lane.
    pub(in super::super) fail_warp: bool,
    pub(in super::super) throw_warp: bool,
    /// Scripted raw-input pointer generation (`None` = witness not
    /// installed). The warp lane re-reads this immediately before a move.
    pub(in super::super) pointer_activity: Option<u64>,
    /// Scripted declared warp capability (fail-closed default: false).
    pub(in super::super) warp_capable: bool,
    pub(in super::super) pending_invalidation: bool,
    pub(in super::super) frame_writes: usize,
    pub(in super::super) membership_writes: usize,
    /// Frame target passed to each membership actuation, in call order
    /// (`None` = membership-only move, never a frame write).
    pub(in super::super) membership_frames: Vec<Option<Rect>>,
    /// Scripted target GUI-thread focus per HWND (`None` = unreadable).
    /// Absent HWNDs read `Unknown`, like the production fail-closed path.
    pub(in super::super) gui_state: HashMap<u64, GuiFocusState>,
    /// Diagnostics trace switch (see `NativeOps::set_diagnostics_trace`):
    /// `gui_focus_of` performs no scripted read and counts nothing while
    /// false. Tests arm per case.
    pub(in super::super) trace: bool,
    /// Count of actual GUI reads performed (trace-armed only): proves
    /// trace-off passes issue no diagnostics reads.
    pub(in super::super) gui_calls: usize,
    /// Scripted live DPI per window (`None` = unreadable, never guessed).
    pub(in super::super) dpi: HashMap<String, u32>,
    /// Windows whose DPI changes across the write (deterministic stand-in
    /// for a cross-monitor rescale under the call).
    pub(in super::super) dpi_flip: HashSet<String>,
    /// Scripted live native state per `(token, property)`: present = that
    /// value, absent = unreadable (never a fabricated default).
    pub(in super::super) state: HashMap<(String, StateProperty), bool>,
    /// State slots whose native setter reports an explicit refusal.
    pub(in super::super) fail_state: HashSet<(String, StateProperty)>,
    /// State slots whose native setter throws (ambiguous completion).
    pub(in super::super) throw_state: HashSet<(String, StateProperty)>,
    /// Every native state call attempted, in call order.
    pub(in super::super) state_writes: Vec<(String, StateProperty, bool)>,
    /// Scripted R12 preimage publication failure for an above raise.
    pub(in super::super) fail_above_preimage: bool,
    /// Scripted marker storage per token: present = readable storage,
    /// absent = unreadable. Writes update it unless a failure is armed.
    pub(in super::super) intent_storage: HashMap<String, IntentStorage>,
    /// Tokens whose marker storage reads unreadable (holds the reply);
    /// every other unscripted token reads canonical empty storage.
    pub(in super::super) unreadable_intent: HashSet<String>,
    pub(in super::super) fail_intent: HashSet<String>,
    /// Every durable marker-storage publish attempted, in call order.
    pub(in super::super) intent_writes: Vec<(String, Option<IntentData>)>,
}

#[cfg(test)]
impl FakeNative {
    pub(in super::super) fn seeded(host: &FreshHost) -> Self {
        let mut native = Self::default();
        for (token, window) in &host.baseline {
            native.windows.insert(token.clone(), window.clone());
        }
        native.views.clone_from(&host.views);
        // Offline witness/capability stay fail-closed exactly like an
        // unregistered production witness: unavailable generation and no
        // declared warp actuator. Warp-specific rigs opt in explicitly; no
        // test ever touches real raw-input state.
        native
    }

    fn note_write(&mut self) {}

    fn reveal_one(&mut self, token: &str) -> Result<bool, ()> {
        // Every setter attempt records, including refusals and throws: the
        // attempt (not this count) is the at-most-once proof the core
        // reconciles.
        self.reveal_calls.push(token.to_owned());
        if self.throw_reveal.contains(token) {
            return Err(());
        }
        if self.fail_reveal.contains(token) {
            self.note_write();
            return Ok(false);
        }
        if let Some(window) = self.windows.get_mut(token)
            && !self.skip_reveal.contains(token)
        {
            window.hidden = false;
            if let Some(facts) = window.facts.as_mut() {
                facts.visible = true;
            }
        }
        self.note_write();
        Ok(true)
    }

    fn hide_one(&mut self, token: &str, release_foreground: bool) -> Result<bool, ()> {
        self.hide_calls.push(token.to_owned());
        if release_foreground {
            self.hide_release_foreground.push(token.to_owned());
        }
        if self.throw_hide.contains(token) {
            return Err(());
        }
        if self.fail_hide.contains(token) {
            self.note_write();
            return Ok(false);
        }
        if let Some(window) = self.windows.get_mut(token) {
            window.hidden = true;
            if !self.pending_hide.contains(token)
                && !self.uncertain_hide.contains(token)
                && let Some(facts) = window.facts.as_mut()
            {
                facts.visible = false;
            }
        }
        self.note_write();
        Ok(true)
    }

    /// Land a deferred hide explicitly: the outstanding async post takes
    /// effect (`facts.visible = false`) and the unconfirmed mark clears.
    /// The committed claim (`hidden = true`) stays, exactly like a
    /// confirmed hide whose marker the product layer cleared.
    pub(in super::super) fn land_deferred_hide(&mut self, token: &str) {
        self.uncertain_hide.remove(token);
        self.pending_hide.remove(token);
        if let Some(window) = self.windows.get_mut(token)
            && let Some(facts) = window.facts.as_mut()
        {
            facts.visible = false;
        }
    }
}

/// Offline stand-in for an unmanaged foreign foreground: stable per-token
/// HWND plus PID plus creation, distinct across foreign tokens.
#[cfg(test)]
fn synthetic_foreign_identity(token: &str) -> ForegroundIdentity {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    token.hash(&mut hasher);
    let hwnd = hasher.finish().max(0x1_0000_0001);
    ForegroundIdentity {
        hwnd,
        pid: u32::MAX,
        creation: token.to_owned(),
    }
}

#[cfg(test)]
impl NativeOps for FakeNative {
    fn read_window(&mut self, token: &str) -> Option<FreshWindow> {
        self.windows.get(token).cloned()
    }
    fn read_frame(&mut self, token: &str) -> Option<Rect> {
        self.windows.get(token).and_then(|w| w.frame)
    }
    fn read_output_affinity(&mut self, token: &str) -> Option<String> {
        let frame = self.windows.get(token).and_then(|w| w.frame)?;
        // No scripted areas means the live device mapping is unreadable:
        // report unknown instead of the resolution helper's placeholder.
        if self.areas.is_empty() {
            return None;
        }
        Some(super::super::directional_resolution::output_for_rect(
            &self.areas,
            &frame,
        ))
    }
    fn read_homing(&mut self, token: &str) -> Option<(String, String)> {
        self.windows
            .get(token)
            .map(|w| (w.output.clone(), w.workspace.clone()))
    }
    fn read_view(&mut self, output: &str) -> Option<String> {
        self.views.get(output).cloned()
    }
    fn is_foreground(&mut self, token: &str) -> bool {
        self.foreground.as_deref() == Some(token)
    }
    fn gesture_barrier(&mut self) -> bool {
        self.gesture
    }
    fn read_dpi(&mut self, token: &str) -> Option<u32> {
        self.dpi.get(token).copied()
    }
    fn write_frame(&mut self, token: &str, rect: Rect) -> Result<bool, ()> {
        if self.throw_frame.contains(token) {
            return Err(());
        }
        if self.fail_frame.contains(token) {
            self.note_write();
            return Ok(false);
        }
        if self.dpi_flip.contains(token)
            && let Some(dpi) = self.dpi.get_mut(token)
        {
            *dpi = dpi.wrapping_add(24);
        }
        if !self.clamp_frame.contains(token)
            && let Some(window) = self.windows.get_mut(token)
        {
            window.frame = Some(rect);
        }
        self.frame_writes += 1;
        self.note_write();
        Ok(true)
    }
    fn move_membership(
        &mut self,
        token: &str,
        out: &str,
        ws: &str,
        frame: Option<Rect>,
    ) -> Result<bool, ()> {
        if self.throw_membership.contains(token) {
            return Err(());
        }
        if self.fail_membership.contains(token) {
            self.note_write();
            return Ok(false);
        }
        self.membership_frames.push(frame);
        if let Some(window) = self.windows.get_mut(token) {
            window.output = out.to_owned();
            window.workspace = ws.to_owned();
            // Membership-only lane: the offline stand-in never moves
            // frames here (production `LiveNative` writes the core-owned
            // frame under the same gates; geometry still converges
            // through the deferred frame phase). The actuation target
            // rides only as input for the production seam.
            let _ = frame;
        }
        self.membership_writes += 1;
        self.note_write();
        Ok(true)
    }
    fn switch_view(&mut self, output: &str, logical: &str) -> Result<bool, ()> {
        let key = format!("{output}/{logical}");
        if self.throw_view.contains(&key) {
            return Err(());
        }
        if self.fail_view.contains(&key) {
            self.note_write();
            return Ok(false);
        }
        self.views.insert(output.to_owned(), logical.to_owned());
        // Production view switches hide departing members and reveal
        // entering ones. The offline stand-in mirrors that visibility in
        // the live facts too: host facts are authoritative, so a committed
        // hide claim alone would leave post-switch reads stale.
        for window in self.windows.values_mut() {
            if window.output == output {
                // Sticky windows are visible on every workspace, exactly
                // like the adapter's combined-switch departure rule.
                let departing = window.workspace != logical && !window.sticky;
                let iconic = window.iconic;
                window.hidden = departing;
                if let Some(facts) = window.facts.as_mut() {
                    facts.visible = !departing && !iconic;
                }
            }
        }
        self.note_write();
        Ok(true)
    }
    fn switch_view_nonactivating(&mut self, output: &str, logical: &str) -> Result<bool, ()> {
        self.switch_view(output, logical)
    }
    fn reveal_windows_batch(&mut self, tokens: &[&str]) -> Vec<Result<bool, BatchVisibilityError>> {
        tokens
            .iter()
            .map(|token| {
                if self.hook_interrupt_reveal.contains(*token) {
                    Err(BatchVisibilityError::Interrupted)
                } else {
                    self.reveal_one(token)
                        .map_err(|()| BatchVisibilityError::Failed)
                }
            })
            .collect()
    }
    fn hide_windows_batch(
        &mut self,
        items: &[HideBatchItem],
    ) -> Vec<Result<bool, BatchVisibilityError>> {
        // Bystanders first, the entry-foreground release last, mirroring
        // the production single-phase ordering; results map back to
        // input order.
        let entry_fg = self.foreground.clone();
        let is_last = |item: &HideBatchItem| {
            item.release_foreground && entry_fg.as_deref() == Some(item.token.as_str())
        };
        let mut results: Vec<Option<Result<bool, BatchVisibilityError>>> = vec![None; items.len()];
        for pass_last in [false, true] {
            for (index, item) in items.iter().enumerate() {
                if is_last(item) == pass_last {
                    results[index] = Some(if self.hook_interrupt_hide.contains(&item.token) {
                        Err(BatchVisibilityError::Interrupted)
                    } else {
                        self.hide_one(&item.token, item.release_foreground)
                            .map_err(|()| BatchVisibilityError::Failed)
                    });
                }
            }
        }
        results
            .into_iter()
            .map(|r| r.expect("every hide item settled"))
            .collect()
    }
    fn hide_uncertain(&mut self, token: &str) -> bool {
        self.uncertain_hide.contains(token)
    }
    fn fallback_hide_allowed(&mut self, _token: &str) -> bool {
        true
    }
    fn foreground_managed(&mut self) -> Option<String> {
        self.foreground
            .clone()
            .filter(|token| self.windows.contains_key(token))
    }
    fn foreground_state(&mut self) -> ForegroundState {
        let token = match self.foreground.as_deref() {
            None => return ForegroundState::None,
            Some(token) => token,
        };
        if let Some(w) = self.windows.get(token) {
            return ForegroundState::Known(ForegroundIdentity {
                hwnd: w.key.hwnd,
                pid: w.key.pid,
                creation: w.key.creation.clone(),
            });
        }
        ForegroundState::Known(synthetic_foreign_identity(token))
    }
    /// Offline resolution of one drained foreground HWND: managed HWNDs
    /// report their exact stored identity; anything else reports a
    /// synthetic foreign identity (never equal to a managed in-flight, and
    /// never trusted for HWND-plus-pid-plus-creation equality on its own
    /// beyond that mismatch). Mirrors the production live reads.
    fn foreground_identity_of(&mut self, hwnd: u64) -> ForegroundState {
        if hwnd == 0 {
            return ForegroundState::None;
        }
        if let Some(window) = self.windows.values().find(|w| w.key.hwnd == hwnd) {
            return ForegroundState::Known(ForegroundIdentity {
                hwnd: window.key.hwnd,
                pid: window.key.pid,
                creation: window.key.creation.clone(),
            });
        }
        ForegroundState::Known(ForegroundIdentity {
            hwnd,
            pid: u32::MAX,
            creation: format!("foreign-{hwnd}"),
        })
    }
    fn gui_focus_of(&mut self, hwnd: u64) -> GuiFocusState {
        if !self.trace {
            return GuiFocusState::Unknown;
        }
        self.gui_calls = self.gui_calls.saturating_add(1);
        self.gui_state
            .get(&hwnd)
            .copied()
            .unwrap_or(GuiFocusState::Unknown)
    }
    fn set_diagnostics_trace(&mut self, trace: bool) {
        self.trace = trace;
    }
    fn diagnostics_trace(&self) -> bool {
        self.trace
    }
    fn focus_window_traced(&mut self, token: &str) -> (Result<bool, ()>, FocusCallDiag) {
        // Offline mirror of the production record: stamps strictly around
        // the primitive lane, `gui_before` sampled immediately before it
        // when traced. `move_size` is the pre-primitive veto lane (no
        // primitive, honest `Ok(false)`); `fail_focus` is a ran-but-refused
        // primitive; `throw_focus` is a ran-and-threw primitive. The
        // offline mirror reports no input-lane outcome.
        if self.move_size.contains(token) {
            self.note_write();
            return (
                Ok(false),
                FocusCallDiag {
                    primitive_called: false,
                    native_return: None,
                    api: None,
                    call_mono_ms: None,
                    ret_mono_ms: None,
                    gui_before: None,
                    refusal_gate: None,
                    refusal_reason: None,
                    target_visible: None,
                    target_cloaked: None,
                    target_hidden: None,
                    fg_identity: None,
                    fg_gate_identity: None,
                    fg_veto_kind: None,
                    fg_readable: None,
                    fg_shell: None,
                    fg_fullscreen: None,
                    fg_visible: None,
                    fg_exe: None,
                    desktop_exception: false,
                },
            );
        }
        let gui_before = if self.trace {
            let hwnd = self.windows.get(token).map(|w| w.key.hwnd).unwrap_or(0);
            self.gui_calls = self.gui_calls.saturating_add(1);
            Some(
                self.gui_state
                    .get(&hwnd)
                    .copied()
                    .unwrap_or(GuiFocusState::Unknown),
            )
        } else {
            None
        };
        let call_mono_ms = super::super::trace::log_mono_ms();
        // A native setter is dispatched (accepted, refused, or threw): the
        // move/size pre-veto above returns before this point and records
        // nothing here.
        self.focus_calls.push(token.to_owned());
        let (outcome, native_return) = if self.throw_focus.contains(token) {
            (Err(()), None)
        } else if self.fail_focus.contains(token) {
            self.note_write();
            (Ok(false), Some(false))
        } else {
            self.foreground = Some(token.to_owned());
            self.note_write();
            // Simulate the OS activation the primitive caused: the
            // dispatch-time read above keeps the pre value while the
            // read-back landing read below observes the post value.
            if let Some(window) = self.windows.get(token) {
                let hwnd = window.key.hwnd;
                let thread = self
                    .gui_state
                    .get(&hwnd)
                    .copied()
                    .map(|state| match state {
                        GuiFocusState::Known { thread, .. } => thread,
                        GuiFocusState::Unknown => 0,
                    })
                    .unwrap_or(0);
                self.gui_state.insert(
                    hwnd,
                    GuiFocusState::Known {
                        thread,
                        active: hwnd,
                        focus: hwnd,
                    },
                );
            }
            (Ok(true), Some(true))
        };
        let ret_mono_ms = super::super::trace::log_mono_ms();
        (
            outcome,
            FocusCallDiag {
                primitive_called: true,
                native_return,
                api: Some(FOCUS_SETTER_API),
                call_mono_ms: Some(call_mono_ms),
                ret_mono_ms: Some(ret_mono_ms),
                gui_before,
                refusal_gate: None,
                refusal_reason: None,
                target_visible: None,
                target_cloaked: None,
                target_hidden: None,
                fg_identity: None,
                fg_gate_identity: None,
                fg_veto_kind: None,
                fg_readable: None,
                fg_shell: None,
                fg_fullscreen: None,
                fg_visible: None,
                fg_exe: None,
                desktop_exception: false,
            },
        )
    }
    fn focus_window(&mut self, token: &str) -> Result<bool, ()> {
        self.focus_window_traced(token).0
    }

    fn read_cursor(&mut self) -> Option<(i32, i32)> {
        self.cursor
    }
    fn move_cursor(&mut self, x: i32, y: i32) -> Result<bool, ()> {
        if self.throw_warp {
            return Err(());
        }
        if self.fail_warp {
            self.note_write();
            return Ok(false);
        }
        self.cursor = Some((x, y));
        self.warp_calls.push((x, y));
        self.note_write();
        Ok(true)
    }
    fn warp_capable(&mut self) -> bool {
        self.warp_capable
    }
    fn pointer_activity(&mut self) -> Option<u64> {
        self.pointer_activity
    }
    fn poll_external_invalidation(&mut self) -> bool {
        std::mem::take(&mut self.pending_invalidation)
    }
    fn read_state(&mut self, token: &str, property: StateProperty) -> Option<bool> {
        self.state.get(&(token.to_owned(), property)).copied()
    }
    fn write_state(&mut self, token: &str, property: StateProperty, value: bool) -> StateWrite {
        let key = (token.to_owned(), property);
        if property == StateProperty::Above && value && self.fail_above_preimage {
            // Durable preimage publication failed: no native call at all.
            return StateWrite::NotAttempted;
        }
        self.state_writes.push((token.to_owned(), property, value));
        if self.throw_state.contains(&key) {
            return StateWrite::Threw;
        }
        if self.fail_state.contains(&key) {
            return StateWrite::Called(false);
        }
        self.state.insert(key, value);
        StateWrite::Called(true)
    }
    fn read_intent_storage(&mut self, token: &str) -> Option<IntentStorage> {
        if self.unreadable_intent.contains(token) {
            return None;
        }
        Some(self.intent_storage.get(token).copied().unwrap_or_default())
    }
    fn write_intent_storage(&mut self, token: &str, data: Option<IntentData>) -> Result<(), ()> {
        if self.fail_intent.contains(token) {
            return Err(());
        }
        self.intent_writes.push((token.to_owned(), data.clone()));
        self.intent_storage
            .insert(token.to_owned(), IntentStorage::from_data(data));
        Ok(())
    }
}
