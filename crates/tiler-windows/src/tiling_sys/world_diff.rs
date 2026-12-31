#![forbid(unsafe_code)]
//! Native host-diff facade for the single world owner.
//!
//! Actuator over typed [`WorldReplyV4`](tiler_core::world_report::WorldReplyV4)
//! facts against fresh native observations. All setters and proof re-reads
//! go through [`NativeOps`], implemented by the production `LiveNative` and
//! an in-memory fake in offline tests. Geometry converges from the core reply,
//! never from a second policy: this module honors per-row authority, scope
//! authority, holds, transfers, views, migrations, and one-shot focus
//! requests exactly as the reply states them. Workspace lifecycle needs no
//! actuation: the core owns logical workspaces outright.
//!
//! Source-first inputs (M1): [`FreshHost::from_sources`] converts the real
//! per-tick sources over the accepted W1 capture boundary. Window identity
//! comes from [`WindowKey`](crate::native_guards::WindowKey) (never HWND alone),
//! safety facts from the real
//! [`ObservedWindow`](super::observe::ObservedWindow)/[`RetainedRow`](super::retained::RetainedRow)
//! slices, classification (hidden, iconic, unreadable) from the same owner
//! tables capture used, and frames/homing from captured rows. Lifetimes with
//! no provable facts carry `facts: None` and hold; withheld or never
//! inventoried tokens carry no baseline and hold as unknown. Fixtures diverge
//! live facts per flag to prove each fence independently.
//!
//! Native rules reused rather than reinvented:
//! - [`capture_facts_rideable`](super::world_capture::capture_facts_rideable):
//!   eligible or overlay facts ride; every other `classify` refusal has no
//!   window authority lane.
//! - Frame anti-fighting is core-owned (see `tiler_core::world_frames`):
//!   this module attempts every authorized write through [`NativeOps`],
//!   then reports the mechanical facts (setter disposition, immediate
//!   pre-write and post-write frames, DPI pair) as [`FrameAttempt`](tiler_core::world_report::FrameAttempt)
//!   rows for the next report. The core compares desired and observed and
//!   publishes suppression (tiled constraint-clamp holds, withheld float
//!   tokens), which the next pass obeys without re-writing. Ordinary
//!   geometry emits no operation verdict at all: attempt rows plus
//!   observations are the whole contract. Explicit float placements ride
//!   the same raw-attempt lane with their stable operation id plus the
//!   immediate pre-write frame; the core derives confirmation, proven
//!   refusal, and ambiguity from that evidence plus the staged observation.
//!   This module emits no float outcome verdict: a setter boolean or a
//!   readback alone never settles a placement.
//! - The core derives retained transfer completion from observations and
//!   raw membership attempts. Logical view writes remain local proof for
//!   receipt merge and tracing, not native-domain evidence. Focus attempts
//!   report what the immediate foreground readback proves. Windows has no
//!   native workspace creation or removal.
//!
//! Freshness and proof rules (shared core contract):
//! - The reply must be ready, bound to the current adapter/core generation,
//!   and based on the CURRENT watermark, never a dispatched copy. Desired
//!   acceptance is strictly newer than the last applied revision
//!   (`DiffGate::note_applied`); anything else authorizes no setter.
//! - Fresh frames, homing, views, and safety re-read through [`NativeOps`]
//!   immediately before every setter; a gesture barrier suspends geometry.
//!   External invalidation is polled before every setter and stops remaining
//!   unsafe writes, including after geometry/float/create/remove/view/
//!   migration/focus writes.
//! - Transfers, float placements, view transitions and focus requests arm
//!   before their first setter and do not repeat while ambiguous. The
//!   core distinguishes proven refusal from ambiguity using raw attempts
//!   and staged observations. A failed follow view never turns a proven
//!   window arrival into a window refusal.
//! - Desired absence is removal eligibility only: the facade requires a
//!   managed, non-displaced binding plus fresh occupant/visibility proof.
//!   Unknown occupancy keeps.
//! - The writable frame target is `effective_frame` only: `allocation` is the
//!   canonical slot, never a write target.
//! - Partial results are reported honestly; nothing here claims atomicity.

mod apply;
mod focus_diag;
mod fresh;
mod native_ops;
mod proof;
mod state;
mod state_targets;
mod transfer;
mod visibility;

pub(super) use self::apply::apply_world_reply;
#[cfg(test)]
pub(super) use self::apply::show_boundary_ret_max;
pub(super) use self::focus_diag::{
    FOCUS_SETTER_API, FocusCallDiag, GuiFocusState, MAX_RECEIPT_HOMING_DIAG,
};
#[cfg(test)]
pub(super) use self::focus_diag::{
    FocusDispatchDiag, InFlightEventDiag, MAX_INFLIGHT_DIAG, MAX_PENDING_FOREGROUND_META,
    MAX_VISIBILITY_DIAG,
};
pub(super) use self::fresh::{FreshHost, FreshWindow};
#[cfg(test)]
pub(super) use self::native_ops::FakeNative;
pub(crate) use self::native_ops::IntentStorage;
pub(super) use self::native_ops::{
    BatchVisibilityError, ForegroundIdentity, ForegroundState, HideBatchItem, NativeOps, StateWrite,
};
pub(super) use self::state::{ApplyStats, FramePostDiag, HostDiff, MAX_FRAME_POST_DIAG};
#[cfg(test)]
pub(super) use self::state::{DispatchFences, InFlightFocus};
pub(super) use self::transfer::{LogicalViewWrite, float_no_effect_proven};
