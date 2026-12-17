//! Trace-only focus/foreground diagnostics carried on an apply pass:
//! dispatch records, in-flight clearing rows, trace labels, and caps.

use super::native_ops::{ForegroundState, NativeOps};

/// Guarded trace label for one foreground state: `none` (verifiably no
/// foreground), `unknown` (unreadable, fail closed), else the raw
/// `hwnd:pid:creation` triple. Titles, exe paths, and content never ride
/// the trace; the triple joins to `member-admitted` rows (same fields) to
/// identify whether a `foreground-changed` veto saw a managed member or
/// a foreign window. Managed identity alone never proves causality.
pub(in super::super) fn fg_trace_label(state: &ForegroundState) -> String {
    match state {
        ForegroundState::None => "none".to_owned(),
        ForegroundState::Unknown => "unknown".to_owned(),
        ForegroundState::Known(identity) => format!(
            "hwnd:{}:pid:{}:creation:{}",
            identity.hwnd, identity.pid, identity.creation
        ),
    }
}

/// GUI-thread focus for one window's owning thread: the thread plus its
/// currently active and keyboard-focus windows. Numeric identities only:
/// no titles, exe paths, or content ever ride the trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum GuiFocusState {
    Unknown,
    Known {
        thread: u32,
        active: u64,
        focus: u64,
    },
}

/// Guarded trace label for one [`GuiFocusState`]: `unknown` when unreadable,
/// else the raw `thread:active:focus` triple joining to `member-admitted`
/// rows. Readability alone never proves which window the user sees.
pub(in super::super) fn gui_trace_label(state: &GuiFocusState) -> String {
    match state {
        GuiFocusState::Unknown => "unknown".to_owned(),
        GuiFocusState::Known {
            thread,
            active,
            focus,
        } => format!("thread:{thread}:active:{active}:focus:{focus}"),
    }
}

/// Per-native-call focus record: what the adapter dispatched versus what
/// the native setter actually did. `primitive_called` is true only when the
/// `SetForegroundWindow` primitive ran; `api` is `Some` only then, `None`
/// on any pre-primitive veto. `native_return` is the raw primitive bool
/// (`Some(ok)`) whenever the primitive returned one, even when a later
/// post-setter fence turns the wrapper outcome into `Err`; `None` when the
/// primitive never ran (early veto) or never returned a bool (throwing
/// seam). `call_mono_ms`/`ret_mono_ms` strictly bracket
/// the primitive on the shared log `mono_ms` basis, never the surrounding
/// preflight. `gui_before` is the trace-gated target GUI-thread read
/// immediately before the call (`None` when trace is off: suppressed, never
/// `Unknown`-fabricated). The refusal detail below is refusal-only and
/// trace-armed only: `Some` solely on a traced `Ok(false)` pre-primitive
/// veto (scope, hosted child, focus classification, focus-write veto, move/size
/// veto), `None` on every other outcome including success and off-trace vetos,
/// so success and off-trace paths probe nothing extra. `refusal_gate` names the
/// vetoing gate (`scope`, `hosted`, `classify-focus`, `focus-write-veto`,
/// `move-size-veto`); `refusal_reason` carries the focus-classification
/// reason only (`None` on the other gates). `target_visible`/`target_cloaked`
/// snapshot the observed target facts at dispatch and `target_hidden` the
/// hide-claim ledger at dispatch (identity only, never captions, paths, or
/// app content). `target_visible` is normally `Some(true)`: observation
/// rejects invisible windows up front, but a later facts re-read can race
/// to `visible: false`. Such a target refuses through `scope` if out of
/// scope, otherwise through `classify-focus` with reason `hidden`. `fg_identity`
/// samples the foreground HWND at dispatch as `none` (no foreground),
/// `target` (foreground already names the refused target HWND), or `other`.
/// It is a post-veto HWND relation only, not a fully identity-validated
/// foreground read and not gate-time causal proof: the vetos already decided
/// before this sample, and only a fresh proven read proves arrival.
/// The `fg_gate_*` detail below is refusal-only, trace-armed, and
/// `focus-write-veto`-only: `Some` solely on a traced `Ok(false)`
/// focus-write veto, `None` on every other gate and outcome. It replays the
/// gate's own decision reads (never a new native probe): `fg_gate_identity`
/// is the gate-time foreground HWND relation (`none`/`target`/`other`)
/// from the veto's own foreground sample, distinct from the later
/// post-veto `fg_identity` sample above; `fg_veto_kind` is the coarse veto
/// class (`readable-fullscreen` for a readable captionless-fullscreen
/// foreground, `unreadable` for a vetoed foreground that never validated
/// as the same-pass hidden departure, `hidden-departure` for a veto after
/// the foreground matched the known same-pass hidden departure);
/// `fg_readable` is the visible-lane readability of that sample;
/// `fg_shell`/`fg_fullscreen` are its facts when read (including the hidden
/// read inside the departure lane). `fg_visible` is the visible-read fact
/// on the readable lane, otherwise the existing entry `is_visible`
/// decision. `fg_exe` is the
/// foreground executable basename only, never a full path. `fg_shell` is
/// the observed shell boolean, never a class name; the relation is an HWND
/// relation, never a validated identity.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(in super::super) struct FocusCallDiag {
    pub(in super::super) primitive_called: bool,
    pub(in super::super) native_return: Option<bool>,
    pub(in super::super) api: Option<&'static str>,
    pub(in super::super) call_mono_ms: Option<u64>,
    pub(in super::super) ret_mono_ms: Option<u64>,
    pub(in super::super) gui_before: Option<GuiFocusState>,
    pub(in super::super) refusal_gate: Option<&'static str>,
    pub(in super::super) refusal_reason: Option<&'static str>,
    pub(in super::super) target_visible: Option<bool>,
    pub(in super::super) target_cloaked: Option<bool>,
    pub(in super::super) target_hidden: Option<bool>,
    pub(in super::super) fg_identity: Option<&'static str>,
    pub(in super::super) fg_gate_identity: Option<&'static str>,
    pub(in super::super) fg_veto_kind: Option<&'static str>,
    pub(in super::super) fg_readable: Option<bool>,
    pub(in super::super) fg_shell: Option<bool>,
    pub(in super::super) fg_fullscreen: Option<bool>,
    pub(in super::super) fg_visible: Option<bool>,
    pub(in super::super) fg_exe: Option<String>,
    /// True only when the foreground-fullscreen veto was passed through the
    /// exact-desktop explicit-selection exception on this call (the setter
    /// may still have refused at a later gate, so this never implies
    /// actuation or arrival). `false` on every other path, so rows without
    /// the exception keep their prior shape.
    pub(in super::super) desktop_exception: bool,
}

/// Trace-only native API vocabulary for focus dispatch rows: the exact
/// setter that ran. `SetForegroundWindow` is the synchronous activating
/// focus call (its boolean return never proves arrival; only the
/// read-back does, and no `GetLastError` is read: the API defines no
/// useful last error). Ordinary focus synthesizes no input: the snapkey
/// release mask is the only E8 `SendInput` owner, never this path. The
/// nonactivating view path hides/reveals through async `SetWindowPos`
/// without pumping (hide `0x4097`, show `0x4057`, see
/// [`crate::product_hide::sys::NA_POS_HIDE_FLAGS`]/
/// [`crate::product_hide::sys::NA_POS_SHOW_FLAGS`]). A focus activation can
/// land later or never; a visibility post is nonactivating, not a focus
/// setter. Effect rows that dispatched no setter carry `api: None`;
/// executed visibility calls ride `visibility_posts`, never the veto row.
pub(in super::super) const FOCUS_SETTER_API: &str = "SetForegroundWindow";

/// Trace-only per-request focus dispatch record (stage 4b FFC oracle).
/// One row per retained focus request, bounded by
/// [`MAX_FOCUS_DIAG`]: `dispatched` tells whether the native focus setter
/// ran; `setter` is the raw setter disposition (`accepted`/`refused`/
/// `threw`, or `skipped` when no setter ran); `foreground` is the immediate
/// foreground proof read right after dispatch (always present, even when
/// false, so dispatched-but-unproven is distinguishable from no setter);
/// `hold` names the individual hold when the request did not prove
/// (`None` only on proven foreground arrival). `fg_baseline`/`fg_live` ride
/// only the `foreground-changed` veto rows: the entry baseline versus the
/// post-switch live read that vetoed, as [`fg_trace_label`] strings, so a
/// later join against `member-admitted` rows identifies managed versus
/// foreign windows without attributing causality from membership alone.
/// Pure trace state, never a policy input: the core consumes no focus
/// outcomes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(in super::super) struct FocusDispatchDiag {
    pub(in super::super) id: String,
    pub(in super::super) target: String,
    pub(in super::super) kind: &'static str,
    pub(in super::super) dispatched: bool,
    pub(in super::super) setter: &'static str,
    pub(in super::super) foreground: bool,
    pub(in super::super) hold: Option<&'static str>,
    pub(in super::super) fg_baseline: Option<String>,
    pub(in super::super) fg_live: Option<String>,
    /// Exact native setter that ran (`SetForegroundWindow` for focus
    /// effects, the async nonactivating `SetWindowPos` path for the
    /// `foreground-changed` veto rows); `None` when no setter ran.
    pub(in super::super) api: Option<&'static str>,
    /// Setter call/return stamps strictly around the native primitive (see
    /// [`FocusCallDiag`]): the actual native call window, not the
    /// post-apply emission time and not the surrounding preflight. `None`
    /// when the primitive never ran. Call-to-return alone never proves
    /// arrival.
    pub(in super::super) call_mono_ms: Option<u64>,
    pub(in super::super) ret_mono_ms: Option<u64>,
    /// Target GUI-thread active/focus read immediately before the primitive
    /// (see [`gui_trace_label`]); `None` when the primitive never ran or
    /// trace is off (suppressed). A dispatch-time read only, never proof
    /// of where focus later landed.
    pub(in super::super) gui_dispatch: Option<String>,
    /// Target GUI-thread active/focus read at the immediate read-back when
    /// the setter proved foreground on this pass (`None` otherwise: no
    /// landing, trace off, or veto). Sampled at `ret_mono_ms`, never at
    /// edge time.
    pub(in super::super) gui_landing: Option<String>,
    /// Owner-clock stamp immediately after the existing `is_foreground`
    /// read-back (TRACE-ONLY, never a native reread). `ret_mono_ms` is the
    /// native return before proof; this is the result proof context. `Some`
    /// only on dispatched rows that ran the read-back; `None` on skipped
    /// rows that never proved. Never a setter-return-as-proof claim.
    pub(in super::super) fg_proof_mono_ms: Option<u64>,
    /// Whether the native setter primitive actually ran for this row
    /// (adapter dispatched vs primitive executed). Pre-primitive vetos
    /// report `dispatched: true` with `primitive_called: false`.
    pub(in super::super) primitive_called: bool,
    /// Raw `SetForegroundWindow` return for this row (`Some(ok)`) whenever
    /// the primitive ran, even when a post-setter fence turns the wrapper
    /// `setter` into `threw`; `None` when the primitive never ran (early
    /// veto) or never returned a bool. Lets a user trace distinguish native
    /// acceptance from wrapper fences without re-reading gates.
    pub(in super::super) native_return: Option<bool>,
    /// Full target native identity (HWND plus PID plus process creation)
    /// for the `member-admitted` join. `None` only when the target
    /// baseline was unknown.
    pub(in super::super) hwnd: Option<u64>,
    pub(in super::super) pid: Option<u32>,
    pub(in super::super) creation: Option<String>,
    /// Trace-only refusal detail projected from [`FocusCallDiag`]: the
    /// vetoing pre-primitive gate plus non-sensitive safe state, `Some`
    /// solely on a traced `Ok(false)` pre-primitive veto (see
    /// [`FocusCallDiag`]), `None` otherwise. Serialized into the
    /// `world-apply` row only when `refusal_gate` is `Some`; non-refusal
    /// rows omit the keys entirely, so row parsers must tolerate their
    /// absence. Refusal rows retain a null `refusal_reason` outside the
    /// classification gate. `fg_identity` stays a post-veto HWND relation there too,
    /// never gate-time causal proof. The `fg_gate_*` detail rides only the
    /// traced `focus-write-veto` refusal rows (see [`FocusCallDiag`]);
    /// every other refusal row omits those keys entirely.
    pub(in super::super) refusal_gate: Option<&'static str>,
    pub(in super::super) refusal_reason: Option<&'static str>,
    pub(in super::super) target_visible: Option<bool>,
    pub(in super::super) target_cloaked: Option<bool>,
    pub(in super::super) target_hidden: Option<bool>,
    pub(in super::super) fg_identity: Option<&'static str>,
    pub(in super::super) fg_gate_identity: Option<&'static str>,
    pub(in super::super) fg_veto_kind: Option<&'static str>,
    pub(in super::super) fg_readable: Option<bool>,
    pub(in super::super) fg_shell: Option<bool>,
    pub(in super::super) fg_fullscreen: Option<bool>,
    pub(in super::super) fg_visible: Option<bool>,
    pub(in super::super) fg_exe: Option<String>,
    /// Trace-only exact-desktop exception marker projected from
    /// [`FocusCallDiag`]: `true` solely when this dispatch passed the
    /// foreground-fullscreen veto through the explicit-selection desktop
    /// exception. The marker records the gate pass only: a later gate may
    /// still refuse (or the setter may never run), so it never implies
    /// actuation or arrival. Serialized into the `world-apply` row only
    /// when `true`; rows without the exception omit the key entirely.
    pub(in super::super) desktop_exception: bool,
}

/// Trace-only in-flight clearing/landing record: why one remembered focus
/// flight ended. `cause` is one of `landed-own` (exact full-identity plus
/// lifetime match on a drained edge), `superseded-foreign` (another
/// readable foreground), `superseded-new-setter` (a newer accepted setter
/// replaced it), `consumed-na-own-landing` / `superseded-na-guard` (the
/// nonactivating-view guard consumed or cleared it), `lifetime-end` (target
/// departed or recycled before any edge), or `reset-generation` (namespace
/// reset). `edge_*` carry the clearing edge's delivery/owner timestamps
/// (`None` for non-edge clears); `resolve_mono_ms` is the apply-entry or
/// setter moment that cleared it. `gui` is the target GUI-thread
/// active/focus sampled at `resolve_mono_ms` (`None` when trace is off or
/// unreadable: suppressed, never edge-time). Clearing rows never
/// claim the edge caused the activation, only that the remembered flight
/// ended here.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(in super::super) struct InFlightEventDiag {
    pub(in super::super) token: String,
    pub(in super::super) effect: String,
    pub(in super::super) cause: &'static str,
    pub(in super::super) edge_event_ms: Option<u32>,
    pub(in super::super) edge_queued_mono_ms: Option<u64>,
    pub(in super::super) edge_drain_mono_ms: Option<u64>,
    pub(in super::super) resolve_mono_ms: u64,
    pub(in super::super) gui: Option<String>,
    /// Full remembered target identity (HWND plus PID plus process
    /// creation) for the `member-admitted` join.
    pub(in super::super) hwnd: Option<u64>,
    pub(in super::super) pid: Option<u32>,
    pub(in super::super) creation: Option<String>,
}

/// Trace-only resolution-time GUI read: the target GUI-thread label
/// sampled now, or `None` when trace is off (suppressed: the seam performs
/// no native read). Never a gate, never proof of arrival.
pub(in super::super) fn gui_resolution_label(ops: &mut dyn NativeOps, hwnd: u64) -> Option<String> {
    if !ops.diagnostics_trace() {
        return None;
    }
    Some(gui_trace_label(&ops.gui_focus_of(hwnd)))
}

/// Bound for [`FocusDispatchDiag`] rows per apply pass. The retained focus
/// request is already bounded by the reply byte budget; this caps only the
/// retained trace rows with an honest omitted count in the tick diag.
pub(in super::super) const MAX_FOCUS_DIAG: usize = 8;

/// Bound for [`InFlightEventDiag`] rows per apply pass, with an honest
/// omitted count derived from the unbounded `inflight_total` below.
pub(in super::super) const MAX_INFLIGHT_DIAG: usize = 8;

/// Bound for drained foreground-edge metadata retained per pass for the
/// flight join. The production HWND queue itself is unbounded per pass
/// (every drained edge resolves); only this diagnostic sidecar caps.
pub(in super::super) const MAX_PENDING_FOREGROUND_META: usize = 32;

/// Bound for executed visibility-post rows per apply pass, with an honest
/// omitted count in the tick diag. Single source of truth lives at the
/// post site ([`crate::product_hide::sys::MAX_VISIBILITY_POSTS`]); the
/// source accumulator and this pass total share it, so neither side can
/// drift the cap.
pub(in super::super) const MAX_VISIBILITY_DIAG: usize =
    crate::product_hide::sys::MAX_VISIBILITY_POSTS;

/// Bound for post-apply proven-homing trace rows per pass, matching the
/// fresh receipt-views cap in the tick diag so arrival and full-view maps
/// share one bound with honest omission.
pub(in super::super) const MAX_RECEIPT_HOMING_DIAG: usize = 16;
