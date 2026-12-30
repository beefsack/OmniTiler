// Shared apply-lane wire/host types split out of apply.ts (N3) so the
// selection lane can consume them without an import cycle back into
// apply.ts. apply.ts re-exports both for existing callers.

import type { WindowLike, WorkspaceLike } from "gi://Meta";
import type {
    FrameSetter,
    WorldCreationAttempt,
    WorldFocusFeedback,
    WorldFrameAttempt,
    WorldMemberAttempt,
    WorldReply,
    WorldStateAttempt,
    WorldViewAttempt,
} from "../../ts/world-client/src/index";
import type { OmnitilerLogger } from "./log";

// First accepted native-Wayland layout size write for one window
// lifetime (false-clamp fence): the requested size, the
// pre-write dimensions, and the broker clock at the first write.
// Retained only while later observations keep those dimensions;
// any dimension change, target change, generation reset, or
// window exit retires it. At most one entry per live window.
export interface PendingWaylandResize {
    readonly targetW: number;
    readonly targetH: number;
    readonly preW: number;
    readonly preH: number;
    readonly firstAttemptMs: string;
    // Set once this entry's one bounded post-hold wake has fired
    // (KDE armFenceRetry precedent): a persistently held target
    // the core keeps republishing must never loop captures on an
    // idle desktop. A fresh entry from a later fenced write arms
    // its own single wake.
    wakeSpent?: boolean;
}

export interface ApplyHost {
    readonly displayLastUserTime: () => number;
    // Clear native input focus (nothing focused) for a focusless
    // arrival; optional: hosts without it keep the native default.
    readonly unsetInputFocus?: () => boolean;
    // Proved foreground read for the clear-focus spend: a window id,
    // null for a proved no-focus foreground, undefined when the
    // read itself is unproved (throwing, dead or unreadable focus
    // object). A clear never spends on unknown foreground evidence.
    readonly provedForeground: () => string | null | undefined;
    // Session-lock read for the clear spend: true unless the
    // session is proved unlocked (the clear refuses, never spends
    // blind behind a lock screen).
    readonly sessionLocked: () => boolean;
    // Spend-once fence for clear focus requests: true when this
    // exact (id, rev) clear already spent in this generation.
    readonly focusClearSpent: (id: string, rev: string) => boolean;
    readonly markFocusClearSpent: (id: string, rev: string) => void;
    readonly isStillListed: (win: WindowLike) => boolean;
    // Tiler-owned mode (stage 4): selects the output arrival arm
    // in the selection lane. Absent reads as native host-owned.
    readonly ownedMode?: boolean;
    readonly ownedFocusDeadline?: "expired" | "spent";
    // Live ledger membership for owned arrival samples: true only
    // while this extension holds the window inhibited. Absent
    // reads as never suppressed.
    readonly isSuppressedByUs?: (win: WindowLike) => boolean;
    // Owned two-phase apply (section 5, phase 2 only): spend the
    // focus request after this reply's state/frame lanes instead
    // of before them, so arrival brackets sample the frames this
    // phase just wrote. Absent/false keeps the native order.
    readonly ownedFocusAfterFrames?: boolean;
    // Owned departure-only apply under a grab (capture-loop):
    // controlled visibility is deferred for this apply, so an
    // actively-hidden target alone must not clear focus; live
    // proof the focused window is already hidden still clears.
    // Absent/false keeps the ordinary stale-focus rule.
    readonly ownedVisibilityDeferred?: boolean;
    // Owned departing hide (section 5 step 4): hide the whole
    // live family containing the window, parent first, after
    // the focus spend. The visibility module recomputes the
    // family at call time and clears any family focus first;
    // a refusal (held/unreadable/pinned/focus kept) leaves the
    // family shown. Absent reads as never hidden. On the
    // early-departure path (retained request, target already
    // focused) refuseFocusedFamily asks the visibility module
    // to refuse, before any clear, when live focus belongs to
    // the resolved family.
    readonly hideDepartingFamily?: (win: WindowLike, refuseFocusedFamily?: boolean) => boolean;
    // Tiler-owned send settlement (stage 4b-2): a native grab
    // defers every owned membership move until grab-op-end
    // re-drives a capture; absent reads as no grab.
    readonly grabActive?: () => boolean;
    // At-most-once owned member spend per (operation, window),
    // armed immediately before the first monitor move or the
    // no-call receipt so a possibly executed write never
    // repeats. Absent reads as never attempted.
    readonly memberAttempted?: (op: string, win: string) => boolean;
    readonly markMemberAttempted?: (op: string, win: string) => void;
    // Latest sticky spend per window, keyed on (value, cmdSeq)
    // with null cmdSeq included, armed immediately before the
    // setter so a duplicate Controlled republication never
    // re-calls - at the already-reached target or after a
    // throwing/unchanged setter. The entry survives rows that
    // still publish the property at any authority and retires
    // when an authoritative row drops it (clearStateAttempted),
    // when the window leaves the live roster, or with the
    // generation. Absent reads as never attempted.
    readonly stateAttempted?: (win: string, property: string, target: boolean, cmdSeq: string | null) => boolean;
    readonly markStateAttempted?: (win: string, property: string, target: boolean, cmdSeq: string | null) => void;
    readonly clearStateAttempted?: (win: string, property: string) => void;
    // Logical home from the last applied reply, for the owned
    // member receipt's logical preimage. Absent or null reads
    // as unknown (the receipt rides a null pre).
    readonly previousLogicalHome?: (win: string) => { out: string; ws: string } | null;
    // Live modal family (root first) for an owned cross-output
    // send: the whole family moves to the target monitor.
    // Null holds the send silently; absent reads as the
    // window alone.
    readonly ownedFamilyOf?: (win: WindowLike) => readonly WindowLike[] | null;
    readonly overviewVisible: () => boolean | null;
    readonly readLiveFrame: (win: WindowLike) => { x: number; y: number; w: number; h: number } | null;
    readonly readLiveMembership: (win: WindowLike) => { out: string; ws: string } | null;
    readonly readLiveFullscreen: (win: WindowLike) => boolean | null;
    readonly readLiveMaximized: (win: WindowLike) => boolean | null;
    readonly readLiveSticky: (win: WindowLike) => boolean | null;
    // Fresh-roster resolution by lifetime native id: the only license
    // to touch a workspace object is membership in the roster
    // enumerated for this apply; unresolved ids return null.
    readonly resolveWorkspaceByNativeId: (nativeId: string) => WorkspaceLike | null;
    readonly readLiveView: () => { out: string; ws: string } | null;
    readonly primaryOutputId: () => string | null;
    // Tri-state selector read: null means unreadable. Callers treat
    // null (and throws) as the restrictive primary-only reading at
    // restrictive gates, and require a positive true to relax the
    // empty-bind / unresolved-workspace gates for a static target.
    readonly workspacesOnlyOnPrimary: () => boolean | null;
    readonly monitorIndexOfOut: (out: string) => number | null;
    readonly nativeDynamicRoster: () => boolean;
    readonly inventoryComplete: () => boolean;
    readonly creationSpent: (op: string) => boolean;
    // Fresh roster ids (lifetime namespace) or null when unreadable.
    readonly rosterNativeIds: () => string[] | null;
    // Static-roster actuation: null/false when the setter is absent;
    // a throwing setter propagates to the caller.
    readonly createNativeWorkspace: () => WorkspaceLike | null;
    readonly removeNativeWorkspace: (ws: WorkspaceLike) => boolean;
    // Fresh occupant count on that workspace: windows whose exact
    // Mutter is_on_all_workspaces() read is true are excluded
    // (list_windows folds them onto every workspace; removal
    // relocates only the rest), exact false counts managed or
    // unmanaged alike, or null when unreadable (unknown keeps).
    readonly workspaceWindowCount: (ws: WorkspaceLike) => number | null;
    readonly resolveWindow: (winId: string) => WindowLike | null;
    readonly focusedWinId: () => string | null;
    // Proved focus-follows-cursor lane: the host setting is
    // desired AND accepted by core. Absent or throwing reads as
    // unproved. Only hover-cause requests consult it; every other
    // cause (explicit commands included) actuates regardless.
    readonly focusFollowsCursorProved?: () => boolean;
    readonly inScope: (winId: string) => boolean;
    // Broker-clock stamp (canonical u64 from the bound session), never
    // wall time.
    readonly nowMs: () => string;
    readonly nextFrameAttemptId: () => string;
    // Pending-resize fence state (optional: hosts without it
    // keep the unchanged synchronous readback path). One small
    // entry per live window; created and cleared by the apply
    // lane, pruned by capture staging and generation resets.
    readonly pendingWaylandResizes?: Map<string, PendingWaylandResize>;
    // Follow-view spend-once fence (optional; absent reads as
    // undispatched): production arms the op before the native
    // activation so a refused/threw/async view write never
    // re-activates under the same retained operation, mirroring
    // KWin's dispatchedOps. Cleared with the generation.
    readonly viewDispatched?: (op: string) => boolean;
    // Arm the spend fence; out/wsNative record the dispatched
    // target so late live arrival can prove the op per output.
    readonly markViewDispatched?: (op: string, out: string, wsNative: string) => void;
    // Ops dispatched but not yet proven applied, keyed by op with
    // their recorded (out, native target).
    readonly unprovenViews?: () => ReadonlyMap<string, { readonly out: string; readonly ws: string }>;
    // Proven view application (post readback shows the target, or the
    // target already showed live): ends the op's unproven retention
    // and records it as the output's latest applied view op.
    // Absent reads as never proven (fences retain to generation end).
    readonly noteViewApplied?: (op: string, out: string) => void;
    // Retire dispatched ops on proven ends only (see the prune in
    // applyWorldReply): ops still published, evidenced by a retained
    // attempt, unproven, or latest-applied stay fenced; absent reads
    // as retain-to-generation-end.
    readonly pruneViewDispatched?: (transfers: WorldReply["transfers"], retainOp?: string) => void;
    // Retire owned member spends on proven ends only: spends whose op
    // is absent from the accepted reply's transfers with no retained
    // member attempt retire; absent reads as retain-to-generation-end.
    readonly pruneMemberAttempted?: (transfers: WorldReply["transfers"]) => void;
    readonly log?: OmnitilerLogger;
}

export interface ApplyOutcome {
    deferredOverview: boolean;
    stopped: boolean;
    focusFeedback: WorldFocusFeedback | null;
    focusDeadlineSpent?: true;
    // The expired wait met an already-focused target: diagnostic
    // only, never the failed-pick expiry count.
    focusDeadlineAlreadyFocused?: true;
    frames: WorldFrameAttempt[];
    members: WorldMemberAttempt[];
    views: WorldViewAttempt[];
    states: WorldStateAttempt[];
    creations: WorldCreationAttempt[];
    deferredCreations: DeferredCreationAttempt[];
}

// A creation whose same-turn post-call roster readback was
// unavailable: preserved locally and completed once against the
// first later full roster readback (uncorrelated), never fabricated.
export interface DeferredCreationAttempt {
    readonly op: string;
    readonly ws: string;
    readonly out: string;
    readonly setter: FrameSetter;
    readonly before: string[];
    readonly attemptMs: string;
}
