// World v4 report/reply/envelope JSON shapes (strict v4, no v1/v2/v3 route).
// Keys mirror tiler-protocol/src/world_protocol.rs exactly; the broker
// (`crates/tiler-broker/src/world_broker/capture.rs`) owns sequencing, so the inner
// report below carries NO broker-owned keys (owner, adapter, gen, obs,
// reqSeq, req, cmdSeq, command, monotonicMs): carrying any of them refuses
// as unknown-field server-side. Commands below are the SOLE workspace
// policy route: every selection/send/migration shortcut builds one of
// these, never a synchronous TS desktop decision.

import { compareU64, isCanonicalU64, isCarriedPoint, isCarriedRect as isCarriedRectBounds, isCorrelationId, isGenerationId, isOpaqueId, incrementU64, utf8ByteLength, WORLD_CONTRACT_VERSION, WORLD_MAX_REPLY_BYTES } from "./world-seq";
import { MAX_FOCUS_CHANGES, type FocusChanges } from "./world-focus-changes";
import type { RawWindowFact, WorldObservation } from "./world-observe";
import { rawNativeGestureJson, type NativeGestureSnapshot } from "./world-gesture";

export type WorldMode = "per-output-local" | "global-unique" | "shared";

// Typed send source (v4 exact): a genuinely semantic explicit output, or
// the sole core-owned implicit fallback. Legacy string/null `out`
// payloads refuse server-side; the retired `home-then-cached-live` token
// refuses as an unknown value.
export type SendSource =
    | { explicit: string }
    | { implicit: "home-then-action" };

// Exact v4 command vocabulary (tiler-protocol world_protocol.rs
// decode_command_v4). direction-only intents carry no endpoint; selection
// outputs are null for core-resolved (cursor-first) or an opaque id for a
// genuinely semantic explicit output; send-numbered index 0 is the trailing
// path; migrate-directional is direction-only (the core resolves the action
// source from the neutral report facts).
export type WorldCommand =
    | { op: "focus"; win: string | { currentFocus: true } }
    | { op: "send"; win: string | { currentFocus: true }; out: string; ws: string; follow: boolean }
    | { op: "select-workspace"; out: string; ws: string }
    | { op: "select-numbered"; out: string | null; index: number }
    | { op: "select-relative"; out: string | null; delta: -1 | 1 }
    | { op: "select-previous"; out: string | null }
    | { op: "select-trailing"; out: string | null }
    | { op: "send-relative"; win: string | { currentFocus: true }; source: SendSource; delta: -1 | 1; follow: boolean }
    | { op: "send-numbered"; win: string | { currentFocus: true }; source: SendSource; index: number; follow: boolean }
    | { op: "set-workspace-tiling"; out: string; ws: string; tiled: boolean }
    | { op: "toggle-workspace-tiling"; out: string; ws: string }
    | { op: "toggle-maximize"; win: string | { currentFocus: true } }
    | { op: "toggle-sticky"; win: string | { currentFocus: true } }
    | { op: "toggle-fullscreen"; win: string | { currentFocus: true } }
    | { op: "toggle-orientation"; win: string | { currentFocus: true } }
    | { op: "resize"; win: string | { currentFocus: true }; direction: string; mode: string; press: number }
    | { op: "toggle-float"; win: string | { currentFocus: true }; rect: [number, number, number, number] | null }
    | { op: "migrate-workspace"; from: string; to: string; ws: string }
    | { op: "focus-directional"; win: string | { currentFocus: true }; direction: string }
    | { op: "move-directional"; win: string | { currentFocus: true }; direction: string; sameAxis: string }
    | { op: "send-directional"; win: string | { currentFocus: true }; direction: string; follow: boolean }
    | { op: "migrate-directional"; direction: string };

export type WorldAuthorityScope =
    | { kind: "output"; out: string }
    | { kind: "workspace"; out: string; ws: string };

// Closed scope-authority token plus its hold reason. Controlled/untouched
// rows carry reason ""; hold rows carry exactly one closed hold token.
export type WorldScopeAuth = "controlled" | "untouched" | "hold";
export type WorldHoldReason =
    | "" | "unreadable" | "incomplete-inventory" | "gesture-barrier" | "refused-target"
    | "ambiguous-creation" | "occupied-removal" | "constraint-clamp" | "minimized";

export interface WorldReplyScope {
    scope: WorldAuthorityScope;
    auth: WorldScopeAuth;
    reason: WorldHoldReason;
}
export interface WorldReplyWorkspace {
    // `id` is the stable core logical workspace id; `bind` is the
    // host-owned native desktop id bound to it ("" when unbound).
    id: string;
    out: string;
    bind: string;
    scope: WorldAuthorityScope;
    order: number;
    mode: "tiled" | "floating";
    exist: boolean;
    hold: WorldHoldReason;
    // Explicit trailing-spare designation, present only when true; the
    // parser fills false when the key is absent. Present-but-false refuses.
    trailing: boolean;
}
export interface WorldReplyOutput {
    out: string;
    view: string;
    mode: "tiled" | "floating";
    hold: WorldHoldReason;
}
// Composed visibility target (outbound only): the desired shown state,
// never a native unminimize command. `rev` is the world revision at target
// authorization. `fallback` is core permission for hide-only fallback;
// never set for shows. Null on the row means no visibility target.
export interface WorldReplyVisibility {
    shown: boolean;
    rev: string;
    fallback: boolean;
}
// Independent native-state target (outbound only): the core-resolved target
// for one property. `cmdSeq` names the originating explicit command, never
// a parsed operation id.
export interface WorldReplyStateTarget {
    property: "fullscreen" | "maximized" | "sticky" | "above";
    value: boolean;
    auth: WorldScopeAuth;
    reason: WorldHoldReason;
    cmdSeq: string | null;
    automaticClear?: true;
}
export interface WorldReplyWindow {
    win: string;
    out: string;
    ws: string;
    alloc: [number, number, number, number] | null;
    frame: [number, number, number, number] | null;
    frame_auth: WorldScopeAuth;
    frame_hold: WorldHoldReason;
    member_auth: WorldScopeAuth;
    member_hold: WorldHoldReason;
    // Explicit retained float-placement operation (`frame_op`) or "".
    // The adapter writes float geometry ONLY under a non-empty token,
    // exactly once; ordinary floats carry "" and never take frame writes.
    frame_op: string;
    // Explicit ordinary-float classification: true for every retained float
    // exception row in a controlled scope (user and capacity floats alike).
    // The adapter never infers float from a missing allocation alone: only
    // a floating row with untouched frame authority converges float intent.
    floating: boolean;
    // Diagnostic float origin: "" for ordinary floats and non-floats,
    // "capacity" for capacity floats. Provenance only, never behavior.
    float_origin: "" | "capacity";
    // Explicit command correlation for the published frame target:
    // non-null only with a published explicit retained operation token.
    // Quoted decimal on the wire, null when absent.
    cmdSeq: string | null;
    // Composed visibility target, if any; independent visibility write
    // authority below it. Null/untouched/empty until the lane migrates.
    visibility: WorldReplyVisibility | null;
    visibility_auth: WorldScopeAuth;
    visibility_hold: WorldHoldReason;
    // Independent native-state targets, at most one per property.
    state: WorldReplyStateTarget[];
}
// Presentation-lane window row (ReadWorldPresentation): the projection carries
// no retained frame_op token, so it is the full row without that field.
export type WorldPresentationWindow = Omit<WorldReplyWindow, "frame_op">;
export interface WorldReplyTransfer {
    op: string;
    kind: "window" | "view" | "migration";
    win: string;
    out: string;
    ws: string;
    follow: boolean;
    held: boolean;
    // Retained originating command correlation (null on commandless work,
    // never a parsed id). Quoted decimal on the wire, null when absent.
    cmdSeq: string | null;
    // Explicit parent operation id for a paired migration source-refill view
    // (null everywhere else). Opaque bounded id; never parsed from `op`.
    parent: string | null;
}
// Retained active drag-preview state on WorldReply (separated from
// command outcomes; mirrors tiler-core world_report::DragPreviewV4).
export interface WorldDragHover {
    domainOut: string; domainWs: string; leaf: string; win: string;
    rev: string; prior: { group: string; edge: "left" | "right" | "top" | "bottom" | "center" } | null;
    priorOut: string; priorWs: string;
}
export interface WorldDragPreview {
    id: string; rev: string;
    domainOut: string; domainWs: string; sourceOut: string; sourceWs: string;
    rect: [number, number, number, number];
    hover: WorldDragHover | null;
    win: string;
}
// Correlated per-command outcome on the TakeCommandResult lane (mirrors
// tiler-core world_report::CommandResult without DragPreview).
export type WorldDirectionalOutcome =
    | "focus-refused-floating" | "move-refused-floating"
    | "focus-refused-workspace-floating" | "move-refused-workspace-floating"
    | "move-refused-fullscreen" | "focus-refused-maximize"
    | "focus-float-retained" | "focus-unfocused-retained"
    | "focus-float-refused-stale" | "move-float-refused-stale"
    | "move-float-refused-invalid-geometry" | "move-float-refused-constraints"
    | "move-float-unknown-output" | "focus-float-applied" | "move-float-applied"
    | "move-maximize-clear";
export type WorldDirectionalCause =
    | "no-target" | "unknown-window" | "focus-present" | "no-source" | "no-adjacent-output";
export type WorldRejectKind =
    | "focus-unknown" | "send-target-unknown" | "send-window-unknown" | "send-refused"
    | "view-output-unknown" | "view-target-unknown" | "transfer-in-flight" | "direction-invalid"
    | "scope-held" | "selection-unknown" | "migration-refused" | "operation-refused"
    | "tiling-target-unknown" | "state-unsupported" | "state-unknown" | "fullscreen-not-exitable"
    | "stale-render-target";
export type WorldReplyResult =
    | { op: "toggle-float"; win: string; rect: [number, number, number, number] | null; noSpace: boolean }
    | { op: "maximize"; win: string; maximized: boolean; clearFullscreen: boolean; wasMaximized: boolean }
    | {
        op: "directional"; outcome: WorldDirectionalOutcome;
        win: string | null; rect: [number, number, number, number] | null; cause: WorldDirectionalCause | null;
    }
    | { op: "rejected"; kind: WorldRejectKind }
    | {
        op: "migrate-workspace"; direction: string;
        sourceOut: string; sourceWs: string; targetOut: string; targetWs: string;
        members: string[]; floats: number;
    };
// One positional capture-local inline command outcome (broker
// world_reply_write::BrokerInlineResult): `ready` carries the same closed
// command result as the take lane (null means the snapshot alone is the
// outcome), `failed` carries the core rejection kind as both kind and
// message, and `not-run` is a valid pre-ready bootstrap or unexecuted entry.
// There is no top-level result lane; cross-row operation correlation and
// ready/pre-ready admission stay controller policy.
export type WorldInlineResult =
    | { outcome: "ready"; result: WorldReplyResult | null }
    | { outcome: "failed"; kind: string; message: string }
    | { outcome: "not-run" };
export type WorldFocusCause =
    | "explicit-command" | "automatic-admission" | "focus-follows-cursor" | "positive-close";
// One frozen afterShown member row: the required window lifetime, its
// frozen logical home, and the required nullable final desire frame.
export interface WorldAfterShownMember {
    win: string;
    out: string;
    ws: string;
    frame: [number, number, number, number] | null;
}
// One frozen afterShown scope row: the frozen logical home.
export interface WorldAfterShownScope {
    out: string;
    ws: string;
}
// Frozen selection dependencies for a selection-backed explicit focus
// request: the existing parent operation id, the quoted issuing
// observation counter, the required members, native-view targets and the
// affected selected/departing scopes. Null replaces awaitShown:false;
// non-null replaces awaitShown:true.
export interface WorldAfterShown {
    op: string;
    obs: string;
    members: WorldAfterShownMember[];
    views: WorldAfterShownScope[];
    selected: WorldAfterShownScope[];
    departing: WorldAfterShownScope[];
}
// One retained focus request (outbound only): the frozen target of the
// winning focus decision plus its frozen activation scope, cause, command
// correlation and frozen selection dependencies. Null carries no focus
// intent. Only explicit-command carries non-null cmdSeq and may carry
// non-null afterShown.
export interface WorldFocusRequest {
    id: string;
    target: string;
    rev: string;
    cause: WorldFocusCause;
    out: string;
    ws: string;
    cmdSeq: string | null;
    afterShown: WorldAfterShown | null;
}
// Terminal retained-operation verdicts incorporated by this report, at most
// one entry per retired operation (directional maximize-clear verdicts and
// explicit float-placement verdicts). Only `float-frame-proven` means native
// observation confirmed the target; a clear continuation means the intent
// resumed, never that the final frame arrived.
export interface WorldReplyOperationSettlement {
    win: string;
    kind: "clear" | "float";
    op: string;
    outcome:
    | "continued-tiled" | "continued-float" | "refused-proven"
    | "abandoned-external-clear" | "abandoned-focus-changed" | "abandoned-view-changed"
    | "abandoned-homing-changed" | "abandoned-closed" | "abandoned-fullscreen"
    | "superseded" | "continuation-refused"
    | "float-frame-proven" | "float-refused-proven" | "float-abandoned";
    // Empty, a closed reject kind, or one of 16 narrow settlement tokens.
    cause: string;
}
// One terminal selection event: the output owner, the existing parent
// transfer/view operation, the terminal accounting outcome, the frozen switch
// target failures (empty on complete), the core-derived foreground outcome,
// and whether separately authorized fallback hides ran (never on this lane).
export interface WorldReplySwitchEvent {
    out: string;
    op: string;
    outcome: "complete" | "completed-with-failures";
    failed: string[];
    focus: "proven" | "refused" | "unproven";
    fallback: boolean;
}
// One narrow-hold diagnostic: the held scope plus the affected lane, the
// identifiable row id, and the closed diagnostic kind. No dedup: repeated
// rows are independent evidence.
export interface WorldReplyDiagnostic {
    scope: WorldAuthorityScope;
    row: "screen" | "window" | "native" | "attempt" | "presentation";
    id: string | null;
    kind: "unreadable" | "invalid-fact" | "conflicting-fact";
}
// Explicit native creation authorization (capability-gated core desire):
// at most one entry per outstanding core-owned creation, each executed at
// most once per stable `op`. An unbound workspace row without a desire row
// authorizes nothing. Core owns binding; the adapter never owns a
// logical binding table.
export interface WorldNativeCreation {
    op: string;
    ws: string;
    out: string;
}
// Raw native creation evidence for the report lane: the mechanical facts
// behind one native desktop create call (live native orders immediately
// before/after plus the host-correlated created id when the host can prove
// which fresh desktop its call produced). `created` null means
// uncorrelated. At most one entry per outstanding creation op; receipts
// persist across reports until the core incorporates them.
export interface WorldCreationAttempt {
    op: string;
    ws: string;
    out: string;
    setter: "accepted" | "refused" | "threw";
    before: string[];
    after: string[];
    created: string | null;
    attemptMs: string;
}
// Mechanical outcome of one native setter call. Pure actuator disposition,
// never a policy conclusion: `accepted` means the setter reported success
// (the caller still re-reads; success alone never proves completion),
// `refused` is an explicit native refusal, `threw` is a throwing/ambiguous
// call that may have executed.
export type FrameSetter = "accepted" | "refused" | "threw";
export interface CalledDisposition {
    kind: "called";
    setter: FrameSetter;
}
// Membership distinguishes no-call target confirmation from pre-call refusal.
export type MemberDisposition =
    | CalledDisposition
    | { kind: "already-at-target" }
    | { kind: "refused-before-call" };
export type FramePurpose =
    | { kind: "layout" }
    | { kind: "float-placement"; op: string; pre: [number, number, number, number] | null };
// One normalized raw frame attempt: the mechanical facts behind a single
// native frame write. `target` echoes the desired frame as correlation;
// `disposition` is `{ kind: "called", setter }`; `readback` is the
// immediate post-write frame (`null` unreadable); `dpiBefore`/`dpiAfter`
// are the live window DPI around the write (`null` unreadable, or the
// adapter coordinate space has no per-window basis; never guessed);
// `attemptMs` is the adapter monotonic clock at the write; `purpose` is
// `{ kind: "layout" }` or `{ kind: "float-placement", op, pre }`. At most
// one latest-wins entry per window.
export interface WorldFrameAttempt {
    win: string;
    target: [number, number, number, number];
    disposition: CalledDisposition;
    readback: [number, number, number, number] | null;
    dpiBefore: number | null;
    dpiAfter: number | null;
    attemptId: string;
    attemptMs: string | null;
    purpose: FramePurpose;
}
// Approved v4 workspace reference (world-contract.md "Typed references"):
// `kind` names the id namespace explicitly, never inferred from the
// string; `out` is the output at sampling time, `ws` the id in that
// namespace. Member rows carry the namespace the host capability
// allows; view rows are native-only. Unreadable rides null, never a
// guess. The exact live homing rides here while `out`/`ws` keep the
// stable target correlation, never rewritten into the evidence.
export type WorldMemberRef =
    | { kind: "logical"; out: string; ws: string }
    | { kind: "native"; out: string; ws: string };
export type WorldViewRef = { kind: "native"; out: string; ws: string };
// One normalized raw membership attempt: the mechanical facts behind a
// single native membership disposition for one window under one retained
// operation - a real setter call (accepted/refused/threw) or a no-call
// already-at-target spend when live homing already matched the native
// target. `pre`/`post` are the exact live WorkspaceRefs immediately
// before/after the disposition (null when unreadable, never forged equal);
// the core translates them through its own per-output bindings. At most
// one latest-wins entry per operation window.
export interface WorldMemberAttempt {
    op: string;
    win: string;
    out: string;
    ws: string;
    disposition: MemberDisposition;
    pre: WorldMemberRef | null;
    post: WorldMemberRef | null;
    attemptMs: string;
}
// One normalized raw view attempt: the mechanical facts behind a single
// native view write for one owning phase (standalone view id, window
// follow parent, migration-target parent, or refill child id). `pre`/
// `post`/`base` are native-only WorkspaceRefs: the live current before
// the write, the live current immediately after, and the
// observation-time current for the target output (null when unreadable).
// The core translates them through its own bindings for the attempt's
// target output. At most one latest-wins entry per owning view phase.
export interface WorldViewAttempt {
    op: string;
    out: string;
    ws: string;
    disposition: CalledDisposition;
    pre: WorldViewRef | null;
    post: WorldViewRef | null;
    base: WorldViewRef | null;
    attemptMs: string;
}
// Closed native-state property vocabulary (world-contract.md
// "StateAttempt"): the four independent native properties. The one-shot
// stack effect stays a distinct action, never `above`.
export type WorldStateProperty = "fullscreen" | "maximized" | "sticky" | "above";
// One normalized raw native-state attempt: the mechanical facts behind a
// single native property write for one window under one authorizing
// revision. `property`/`target` echo the exact core native-state target;
// `rev` is the authorizing WorldReply rev (never the later report obs,
// reqSeq, or the write stamp); `disposition` is `{ kind: "called", setter }`;
// `pre`/`post` are the observed property immediately around
// the call (null when unreadable, never a default); `attemptMs` is the
// original canonical write stamp (redelivery reuses it, never restamps).
// At most one latest-wins entry per window property: the core refuses two
// rows for one property as duplicate-state-attempt.
export interface WorldStateAttempt {
    win: string;
    property: WorldStateProperty;
    target: boolean;
    rev: string;
    disposition: CalledDisposition;
    pre: boolean | null;
    post: boolean | null;
    attemptMs: string;
}
// Bounded typed mechanical reason for a called focus write: empty on an
// ordinary call, otherwise one of the closed tokens. Facts only.
export type FocusCalledReason =
    | "" | "identity-stale" | "scope-held" | "unreadable" | "unsupported"
    | "preimage-unavailable" | "foreground-changed" | "fullscreen" | "game"
    | "show-blocked" | "focus-unproven" | "superseded" | "native-refused";
// Bounded typed mechanical reason for a focus no-call: disjoint from
// VisibilityReason, every token prefixed with `focus-`.
export type FocusNoCallReason =
    | "focus-no-reason" | "focus-identity-stale" | "focus-scope-held"
    | "focus-unreadable" | "focus-unsupported" | "focus-preimage-unavailable"
    | "focus-foreground-changed" | "focus-fullscreen" | "focus-game"
    | "focus-show-blocked" | "focus-foreground-unproven" | "focus-superseded"
    | "focus-native-refused";
export type FocusDisposition =
    | CalledDisposition
    | { kind: "not-called"; reason: FocusNoCallReason };
// One identity-bound visibility read for an arrival bracket: the
// broker-owned observation watermark at the read, the lifetime match, the
// native shown state at the read, and the separate native ineligibility
// facts. Facts only, never a readiness verdict.
export interface WorldVisibilitySample {
    obs: string;
    lifetimeMatched: boolean | null;
    visible: boolean | null;
    suppressionOwned: boolean | null;
    minimized: boolean | null;
    hostHidden: boolean | null;
}
// One raw readiness bracket for an arrival subject: the subject window,
// the broker-owned watermark shared with both samples, the first
// lifetime/visibility read, the native home read between (null when
// unreadable; KDE is host-owned so the native arm always rides), the
// native frame read between (null when unreadable), and the final read.
// Facts only, never a readiness verdict.
export interface WorldArrivalBracket {
    win: string;
    obs: string;
    before: WorldVisibilitySample;
    home: { out: string; ws: string } | null;
    frame: [number, number, number, number] | null;
    after: WorldVisibilitySample;
}
// One correlated one-shot native focus evidence row: the spent focus
// grant correlation (effect id, target, issuing revision) plus the
// at-most-once call/no-call disposition, the mechanical reason, the
// foreground before/after (null unknown, never empty), the foreground
// proof, the readiness brackets (only explicit-command awaitShown grants
// carry them; every other focus rides empty), and the original broker
// dispatch-clock stamp. At most one latest-wins entry per effect id.
export type WorldFocusFeedback =
    | {
        id: string;
        target: string;
        rev: string;
        disposition: CalledDisposition;
        reason: FocusCalledReason;
        pre: string | null;
        post: string | null;
        foregroundProven: boolean;
        arrival: WorldArrivalBracket[];
        attemptMs: string;
    }
    | {
        id: string;
        target: string;
        rev: string;
        disposition: { kind: "not-called"; reason: FocusNoCallReason };
        pre: string | null;
        post: string | null;
        foregroundProven: boolean;
        arrival: WorldArrivalBracket[];
        attemptMs: string;
    };
// Uniform per-reply presentation (mirrors
// tiler-core world_sizing::encode_presentation exactly): the tick-time
// foreground token the shapes were computed for (the renderer revalidates
// the live foreground against it and never paints stale shapes), the
// border shape, the underlay shape, and the pager content. The adapter
// never derives policy from it.
export interface WorldPresentationBorder {
    visible: boolean;
    reason: "" | "disabled" | "no-target" | "minimized" | "maximized" | "fullscreen" | "host-hidden" | "hidden-workspace" | "shell" | "suspended";
    // Anchored border target: the subject window, or null when no target.
    subject: string | null;
    // Exact border outsets (any sign i32), or null when no target.
    outsets: [number, number, number, number] | null;
    // Border width / corner radius (bare ints >= 0), or null when no target.
    width: number | null;
    radius: number | null;
    // Frame witness proving the border geometry, or null when unproven.
    witness: { win: string; obs: string; frame: [number, number, number, number]; foreground: string } | null;
}
export type WorldPresentationUnderlay =
    | {
        status: "found"; reason: "";
        baseRev: string;
        homeOut: string; homeWs: string;
        group: string; leaf: string; win: string;
        union: [number, number, number, number];
        outer: [number, number, number, number];
        members: Array<{ leaf: string; win: string; rect: [number, number, number, number] }>;
    }
    | {
        status: "hidden";
        reason: "disabled" | "minimized" | "maximized" | "fullscreen" | "floating" | "pending" | "diverged" | "root-leaf" | "focus-changed" | "no-group" | "idle" | "suspended" | "unrepresentable";
        baseRev: string | null;
    };
export interface WorldPresentationPagerWindow {
    win: string;
    frame: [number, number, number, number];
}
export interface WorldPresentationPagerWorkspace {
    id: string;
    ordinal: number;
    label: string;
    current: boolean;
    occupied: boolean;
    containsFocused: boolean;
    // Explicit trailing-spare designation, present only when true; the
    // parser fills false when the key is absent.
    trailing: boolean;
    windows: WorldPresentationPagerWindow[];
}
export interface WorldPresentationPagerOutput {
    out: string;
    workspaces: WorldPresentationPagerWorkspace[];
}
// Projection presentation (ReadWorldPresentation): exactly the renderer-read
// fields. The full core presentation extends it with the pager, rev, and
// suspension verdict, which the projection never carries.
export interface WorldPresentationProjection {
    foreground: string;
    border: WorldPresentationBorder;
    underlay: WorldPresentationUnderlay;
}
export interface WorldPresentation extends WorldPresentationProjection {
    // Issuing world revision label for the computed shapes.
    rev: string;
    // Neutral focused-fullscreen suspension verdict (stage 5): the observed
    // output whose shapes are suspended, or null when no focused
    // fullscreen holds. Absent on the wire means null; an explicit null
    // refuses.
    suspendedOutput: string | null;
    pager: WorldPresentationPagerOutput[];
}
export type WorldRosterSlot = { kind: "existing"; native: string } | { kind: "append"; step: string };
export interface WorldRosterHome { out: string; native: string }
export interface WorldRosterProjection { out: string; rows: string[] }
export interface WorldRosterPlan {
    op: string;
    gen: string;
    rev: string;
    obs: string;
    baseline: { epoch: string; order: string[]; projections: WorldRosterProjection[] };
    currents: WorldRosterHome[];
    occupants: Array<{ native: string; windows: Array<{ win: string; out: string }> }>;
    projections: WorldRosterProjection[];
    slots: WorldRosterSlot[];
    members: Array<{ step: string; win: string; before: WorldRosterHome; out: string; target: WorldRosterSlot; deps: string[] }>;
    views: Array<{ step: string; out: string; before: string; target: WorldRosterSlot; deps: string[] }>;
    removals: Array<{ step: string; native: string; deps: string[] }>;
    focus: WorldFocusRequest | null;
}

export type WorldRosterReadback =
    | { kind: "order"; order: readonly string[] }
    | ({ kind: "home" } & WorldRosterHome)
    | { kind: "current"; native: string };
export interface WorldRosterStepFeedback {
    step: string;
    status: "applied" | "appended" | "refused";
    before: WorldRosterReadback | null;
    after: WorldRosterReadback | null;
}
export interface WorldRosterFeedback {
    op: string;
    gen: string;
    rev: string;
    steps: readonly WorldRosterStepFeedback[];
}

// One retained cross-output warp request (outbound only): the frozen
// destination lifetime, its issuing focus-decision revision, the frozen
// destination output/workspace, the carried point, and the pointer-activity
// generation frozen at mint (null when unknown). At most one per reply;
// warp:false hosts accept and ignore a structurally valid request.
export interface WorldWarpRequest {
    id: string;
    target: string;
    rev: string;
    out: string;
    ws: string;
    point: [number, number];
    pointerBaseline: string | null;
}

export interface WorldReply {
    adapter: string;
    gen: string;
    req: string;
    obs: string;
    rev: string;
    rosterPlan?: WorldRosterPlan;
    ready: boolean;
    consumed: boolean;
    scopes: WorldReplyScope[];
    workspaces: WorldReplyWorkspace[];
    outputs: WorldReplyOutput[];
    windows: WorldReplyWindow[];
    transfers: WorldReplyTransfer[];
    // Required nullable retained focus request (bootstrap and not-ready
    // replies carry null). Missing or malformed refuses.
    focusRequest: WorldFocusRequest | null;
    // Required nullable retained active drag preview (bootstrap and
    // non-preview replies carry null). Missing or malformed refuses.
    dragPreview: WorldDragPreview | null;
    gestureSettled: { id: string; committed: boolean } | null;
    // Broker-only bound actuator association for the actual normalized
    // ingress (`{instance, serial, coreId}`), cached in the exact response
    // replay; null on every omitted or unsupported lane.
    // Never a core/protocol field: the broker stamps it, the script vets it.
    gestureAssoc: { instance: string; serial: string; coreId: string } | null;
    // Broker-only bound actuator association for the retained gesture
    // terminal (`{instance, serial, coreId}`), independent of the current
    // capture's ingress association; null when no retained terminal is pinned
    // or on bootstrap/rejection envelopes. The script matches `gestureSettled`
    // and `gestureSettledAssoc` against the current pending native FIFO head.
    gestureSettledAssoc: { instance: string; serial: string; coreId: string } | null;
    operationSettled: WorldReplyOperationSettlement[];
    // Terminal selection events, at most one entry per output (`out`).
    switchSettled: WorldReplySwitchEvent[];
    // Narrow-hold diagnostics: independent evidence rows, never deduped.
    diagnostics: WorldReplyDiagnostic[];
    // Core-owned native creation authorizations for this reply: explicit
    // desires only, at most one entry per outstanding creation op.
    nativeCreations: WorldNativeCreation[];
    // Retained cross-output warp request (the core freezes the winning
    // focus decision's exact target, revision, output, workspace, point,
    // and pointer baseline) or null. This adapter declares warp:false and
    // never warps: any structurally valid request is accepted and ignored,
    // never chased.
    warpRequest: WorldWarpRequest | null;
    // Retained intent desire for one window lifetime (never policy):
    // string is the exact saved bytes, null is an explicit desired slot
    // absence kept after a successful clear, missing rows carry no storage
    // authority and never delete. At most one row per subject. The lane
    // is required on every v4 core reply (bootstrap and capture alike);
    // this adapter compares it against verified durable storage and writes
    // only on difference.
    intentDesired: WorldIntentDesire[];
    presentation: WorldPresentation;
    // Broker transport bindings: per-capture source correlation, the local
    // native-invalidation watermark the capture carried, and the broker
    // dispatch-clock reading (foreign epoch for raw attemptMs stamps).
    source: string;
    nativeInvalid: string;
    clock: string;
    // Capture-local positional outcomes, present only when the request
    // carried a nonempty bounded inlineCommands array. Omitted (never
    // null or empty) on commandless captures and on discovery replies.
    inlineResults?: WorldInlineResult[];
}
export interface WorldRejection {
    outcome: "rejected";
    kind: string;
    message: string;
    gen: string;
    source: string;
    nativeInvalid: string;
    clock: string;
}
// Queue-lane replies (QueueWorldCommand): filed or duplicate, never
// re-executing. globalCmd is the broker command sequence (null only when
// the duplicate predates bounded memory).
export interface WorldQueueReply {
    outcome: "queued" | "duplicate";
    gen: string;
    client: string;
    clientCmd: string;
    globalCmd: string | null;
}
// Take-lane replies (TakeCommandResult): pending while queued or
// undispatched; ready (with the core result, possibly null) or failed
// (with the explicit rejection kind/message) once settled; duplicate after
// bounded eviction (never re-executes).
export type WorldTakeReply =
    | { outcome: "pending"; gen: string }
    | { outcome: "ready"; gen: string; globalCmd: string; result: WorldReplyResult | null }
    | { outcome: "failed"; gen: string; globalCmd: string; kind: string; message: string }
    | { outcome: "duplicate"; gen: string };
// Presentation-lane replies (ReadWorldPresentation): snapshot plus
// presentation plus the renderer-only drop preview, no fx/results/write
// tokens. `preview` is the trimmed drop-preview geometry (paint `rect`,
// mover-home `sourceOut`/`sourceWs`, insertion-neighbor `win`) when the
// cached reply carried a drop preview, else null. `win` is the insertion
// neighbor, never the mover identity: the subscriber must not treat it as
// a mover match. `producerInstance`/`producerSerial` name the actual
// producing native gesture, or nulls when that identity is unproven (a
// renderer hides unproven previews, fail closed).
export interface WorldPreview {
    rect: [number, number, number, number];
    sourceOut: string;
    sourceWs: string;
    win: string;
    producerInstance: string | null;
    producerSerial: string | null;
}
export interface WorldPresentationReply {
    outcome: "presentation";
    gen: string;
    req: string;
    rev: string;
    obs: string;
    // Causal coverage the cached capture covered (nulls when unproven:
    // missing proof yields no drawable coverage, never guessed truth).
    coveredInstance: string | null;
    coveredInvalid: string | null;
    windows: WorldPresentationWindow[];
    presentation: WorldPresentationProjection;
    preview: WorldPreview | null;
}
// Wait-lane replies (WaitWorldWake): the long-held call completes when
// queued work can drain. `wake` carries the advanced server epoch cursor
// (the follow-up capture drains it); `lease` is the idle server lease
// with the cursor unchanged (re-arm with the same cursor); `superseded`
// answers a waiter replaced by a newer registration.
export type WorldWaitReply =
    | { outcome: "wake"; gen: string; cursor: string }
    | { outcome: "lease"; gen: string; cursor: string }
    | { outcome: "superseded"; gen: string };

const DIRECTIONS = new Set(["left", "right", "up", "down"]);

function isRect(value: unknown): value is [number, number, number, number] {
    if (!Array.isArray(value) || value.length !== 4) {
        return false;
    }
    return (value as ReadonlyArray<unknown>).every(
        (n) => typeof n === "number" && Number.isInteger(n),
    );
}

function isI32(value: unknown): value is number {
    return typeof value === "number" && Number.isInteger(value) &&
        value >= -2147483648 && value <= 2147483647;
}

// Carried-rectangle gate over adapter-normalized integer geometry (mirrors
// tiler-core bounds::valid_carried_rect): every reply/presentation/result
// rect must satisfy this, never a bare integer-quad check.
function isCarriedRect(value: unknown): value is [number, number, number, number] {
    if (!isRect(value)) {
        return false;
    }
    const [x, y, w, h] = value;
    return isCarriedRectBounds(x, y, w, h);
}

// Closed hold-reason vocabulary plus the empty non-hold marker.
const HOLD_OR_EMPTY = new Set([
    "", "unreadable", "incomplete-inventory", "gesture-barrier", "refused-target",
    "ambiguous-creation", "occupied-removal", "constraint-clamp", "minimized",
]);

// Staged v4 reply section caps (mirror the core report-side lane caps).
// Over-cap sections refuse the whole message.
const MAX_REPLY_SCOPES = 1024;
const MAX_REPLY_WORKSPACES = 1024;
const MAX_REPLY_OUTPUTS = 16;
const MAX_REPLY_WINDOWS = 10000;
const MAX_REPLY_TRANSFERS = 1024;
const MAX_REPLY_OPERATIONS = 1024;
const MAX_REPLY_NATIVE_CREATIONS = 256;
const MAX_REPLY_SWITCH_EVENTS = 1024;
const MAX_REPLY_DIAGNOSTICS = 10000;
// Capture-local inline batch bound (broker MAX_PENDING_COMMANDS): the
// request refuses when the parked FIFO plus inline array exceeds 128, so a
// committed bound reply lane never exceeds it. The parser also refuses an
// empty lane, since the field is emitted only for nonempty inline work.
export const MAX_INLINE_COMMANDS = 128;
const MAX_STATE_TARGETS_PER_WINDOW = 4;
export const MAX_ROSTER_NATIVE = 25;
const MAX_ROSTER_STEPS = MAX_ROSTER_NATIVE * 2 + MAX_REPLY_WINDOWS + MAX_REPLY_OUTPUTS;

// Closed v4 scope union: the output arm and workspace arm have disjoint key
// sets; no string/composite compatibility form is accepted.
function parseAuthorityScope(value: unknown): WorldAuthorityScope {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("scope-shape");
    }
    const o = value as Record<string, unknown>;
    if (o["kind"] === "output") {
        if (!hasExactKeys(o, ["kind", "out"]) || !isOpaqueId(o["out"])) {
            throw new Error("scope-output");
        }
        return { kind: "output", out: o["out"] as string };
    }
    if (o["kind"] === "workspace") {
        if (!hasExactKeys(o, ["kind", "out", "ws"]) || !isOpaqueId(o["out"]) || !isOpaqueId(o["ws"])) {
            throw new Error("scope-workspace");
        }
        return { kind: "workspace", out: o["out"] as string, ws: o["ws"] as string };
    }
    throw new Error("scope-kind");
}

// Closed authority pair: controlled/untouched rows carry reason "",
// hold rows carry exactly one closed hold token.
function parseAuthorityPair(
    o: Record<string, unknown>, authKey: string, reasonKey: string,
): { auth: WorldScopeAuth; reason: WorldHoldReason } {
    const auth = o[authKey];
    const reason = o[reasonKey];
    if (typeof auth !== "string" || typeof reason !== "string") {
        throw new Error("auth-shape");
    }
    if (auth === "controlled" || auth === "untouched") {
        if (reason !== "") {
            throw new Error("nonhold-reason");
        }
        return { auth, reason: "" };
    }
    if (auth === "hold") {
        if (reason === "" || !HOLD_OR_EMPTY.has(reason)) {
            throw new Error("hold-reason");
        }
        return { auth: "hold", reason: reason as WorldHoldReason };
    }
    throw new Error("auth");
}

// Quoted-decimal counter or null: JSON numbers refuse, never coerce.
function optU64orNull(value: unknown): string | null {
    if (value === null) {
        return null;
    }
    if (typeof value === "string" && isCanonicalU64(value)) {
        return value;
    }
    throw new Error("u64");
}

function reqOpaqueId(value: unknown): string {
    if (!isOpaqueId(value)) {
        throw new Error("opaque-id");
    }
    return value as string;
}

const FOCUS_CAUSES = new Set([
    "explicit-command", "automatic-admission", "focus-follows-cursor", "positive-close",
]);
const MAX_FOCUS_MEMBERS = 10000;
const MAX_FOCUS_VIEWS = 16;
const MAX_FOCUS_SELECTED = 16;
const MAX_FOCUS_DEPARTING = 16;
const FLOAT_OPERATION_OUTCOMES = new Set([
    "float-frame-proven", "float-refused-proven", "float-abandoned",
]);
const OPERATION_OUTCOMES = new Set([
    "continued-tiled", "continued-float", "refused-proven",
    "abandoned-external-clear", "abandoned-focus-changed", "abandoned-view-changed",
    "abandoned-homing-changed", "abandoned-closed", "abandoned-fullscreen",
    "superseded", "continuation-refused",
    "float-frame-proven", "float-refused-proven", "float-abandoned",
]);
// 16 narrow settlement tokens (anything else valid here is a reject kind).
const OPERATION_NARROW_CAUSES = new Set([
    "baseline-non-subject", "closed", "constraints", "early-verdict", "external",
    "fixed", "floating", "homing-loss", "invalid-direction", "invalid-geometry",
    "non-subject-focus", "refused-with-unmaximized", "sticky", "tiling-changed",
    "topology-unreadable", "unknown-output", "unknown-window",
]);
const REJECT_KINDS = new Set([
    "focus-unknown", "send-target-unknown", "send-window-unknown", "send-refused",
    "view-output-unknown", "view-target-unknown", "transfer-in-flight", "direction-invalid",
    "scope-held", "selection-unknown", "migration-refused", "operation-refused",
    "tiling-target-unknown", "state-unsupported", "state-unknown", "fullscreen-not-exitable",
    "stale-render-target",
]);
const SWITCH_OUTCOMES = new Set(["complete", "completed-with-failures"]);
const SWITCH_FOCUS = new Set(["proven", "refused", "unproven"]);
const DIAGNOSTIC_ROWS = new Set(["screen", "window", "native", "attempt", "presentation"]);
const DIAGNOSTIC_KINDS = new Set(["unreadable", "invalid-fact", "conflicting-fact"]);
// Anchored-border hide reasons (v4): no `cloaked` token on this lane.
const BORDER_V4_REASONS = new Set([
    "", "disabled", "no-target", "minimized", "maximized", "fullscreen",
    "host-hidden", "hidden-workspace", "shell", "suspended",
]);

// Shared anchored-border parser: the exact strict v4 border shape used by
// both the presentation decoder and the v2 script formatter (exact 7 keys,
// boolean visible, closed reason set, visible=>reason=="", nullable
// subject/outsets/width/radius/witness shapes). Throws on malformed; the
// formatter catches and fails closed to null. No eligibility or join
// policy: valid descriptors pass unchanged even with null or unjoined
// witness; native event authority owns the narrow border hide.
export function parsePresentationBorder(value: unknown): WorldPresentationBorder {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("presentation-border");
    }
    const b = value as Record<string, unknown>;
    if (!hasExactKeys(b, ["visible", "reason", "subject", "outsets", "width", "radius", "witness"])) {
        throw new Error("presentation-border-keys");
    }
    if (
        typeof b["visible"] !== "boolean" || typeof b["reason"] !== "string" ||
        !BORDER_V4_REASONS.has(b["reason"] as string)
    ) {
        throw new Error("presentation-border-shape");
    }
    if ((b["visible"] as boolean) && (b["reason"] as string) !== "") {
        throw new Error("presentation-border-visible-reason");
    }
    const subject = b["subject"];
    if (subject !== null && !isOpaqueId(subject)) {
        throw new Error("presentation-border-subject");
    }
    const outsets = b["outsets"];
    if (outsets !== null) {
        if (!Array.isArray(outsets) || outsets.length !== 4 || !(outsets as ReadonlyArray<unknown>).every(isI32)) {
            throw new Error("presentation-border-outsets");
        }
    }
    for (const k of ["width", "radius"] as const) {
        const v = b[k];
        if (v !== null && (!isI32(v) || (v as number) < 0)) {
            throw new Error("presentation-border-size");
        }
    }
    const witnessRaw = b["witness"];
    let witness: WorldPresentationBorder["witness"] = null;
    if (witnessRaw !== null && witnessRaw !== undefined) {
        if (typeof witnessRaw !== "object" || Array.isArray(witnessRaw)) {
            throw new Error("presentation-witness");
        }
        const w = witnessRaw as Record<string, unknown>;
        if (!hasExactKeys(w, ["win", "obs", "frame", "foreground"])) {
            throw new Error("presentation-witness-keys");
        }
        if (
            !isOpaqueId(w["win"]) ||
            typeof w["obs"] !== "string" || !isCanonicalU64(w["obs"] as string) ||
            !isCarriedRect(w["frame"]) || !isOpaqueId(w["foreground"])
        ) {
            throw new Error("presentation-witness");
        }
        witness = {
            win: w["win"] as string, obs: w["obs"] as string,
            frame: w["frame"] as [number, number, number, number],
            foreground: w["foreground"] as string,
        };
    }
    return {
        visible: b["visible"] as boolean,
        reason: b["reason"] as WorldPresentationBorder["reason"],
        subject: subject as string | null,
        outsets: outsets as [number, number, number, number] | null,
        width: b["width"] as number | null,
        radius: b["radius"] as number | null,
        witness,
    };
}
const STATE_PROPERTIES = new Set(["fullscreen", "maximized", "sticky", "above"]);
const DRAG_EDGES = new Set(["left", "right", "top", "bottom", "center"]);

// Command constructors: the only workspace-policy vocabulary. Numbered
// index 1..9 (0 is the trailing path for send-numbered); relative delta
// -1/+1. Selection outputs are null for core-resolved (cursor-first) or an
// opaque id for a genuinely semantic explicit output.
export function cmdSelectNumbered(out: string | null, index: number): WorldCommand | null {
    if (!Number.isInteger(index) || index < 1 || index > 9) {
        return null;
    }
    return { op: "select-numbered", out, index };
}
export function cmdSelectRelative(out: string | null, delta: number): WorldCommand | null {
    if (delta !== -1 && delta !== 1) {
        return null;
    }
    return { op: "select-relative", out, delta };
}
export function cmdSelectPrevious(out: string | null): WorldCommand {
    return { op: "select-previous", out };
}
export function cmdSelectTrailing(out: string | null): WorldCommand {
    return { op: "select-trailing", out };
}
export function cmdSend(win: string, out: string, ws: string, follow: boolean): WorldCommand {
    return { op: "send", win, out, ws, follow };
}
// Typed send sources: explicit names a genuinely semantic output, implicit
// selects a core-owned fallback chain. Never a bare string.
export function explicitSource(out: string): SendSource {
    return { explicit: out };
}
export function implicitSource(token: "home-then-action"): SendSource {
    return { implicit: token };
}
export function cmdSendRelative(win: string, source: SendSource, delta: number, follow: boolean): WorldCommand | null {
    if (delta !== -1 && delta !== 1) {
        return null;
    }
    return { op: "send-relative", win, source, delta, follow };
}
// Numbered send over the core-resolved positional ring: index 0 is the
// trailing path (reuse or stable pending token under core), 1..9 are ring
// positions. Resolution is all core; the adapter never maps positions
// locally. Sends never view-switch, including stays.
export function cmdSendNumbered(win: string, source: SendSource, index: number, follow: boolean): WorldCommand | null {
    if (!Number.isInteger(index) || index < 0 || index > 9) {
        return null;
    }
    return { op: "send-numbered", win, source, index, follow };
}
// Planner-owned per-workspace tiling mode: the neutral toggle flips the
// core-retained mode at execution time so racing toggles compose with no
// adapter snapshot policy. The adapter never decides tiling mode locally.
export function cmdToggleWorkspaceTiling(out: string, ws: string): WorldCommand {
    return { op: "toggle-workspace-tiling", out, ws };
}
export function cmdToggleMaximize(win: string): WorldCommand {
    return { op: "toggle-maximize", win };
}
export function cmdToggleSticky(win: string): WorldCommand {
    return { op: "toggle-sticky", win };
}
export function cmdToggleFullscreen(win: string): WorldCommand {
    return { op: "toggle-fullscreen", win };
}
export function cmdToggleOrientation(win: string): WorldCommand {
    return { op: "toggle-orientation", win };
}
// Direct v4 resize (world_protocol.rs decode_command_v4): press is the
// key-repeat index (0 first, saturating at u32). Mode beyond the pair
// the callbacks produce, or an out-of-range press, refuses here.
export function cmdResize(win: string, direction: string, mode: string, press: number): WorldCommand | null {
    if (!DIRECTIONS.has(direction)) {
        return null;
    }
    if (mode !== "inwards" && mode !== "outwards") {
        return null;
    }
    if (!Number.isInteger(press) || press < 0 || press > 4294967295) {
        return null;
    }
    return { op: "resize", win, direction, mode, press };
}
export function cmdMigrateWorkspace(from: string, to: string, ws: string): WorldCommand | null {
    if (from === to) {
        return null;
    }
    return { op: "migrate-workspace", from, to, ws };
}
// Direction-only intents (core-owned topology): the adapter names the
// direction (plus window or follow flag) only; the core resolves the
// strict target. No float routing key on the wire: float-origin fallback
// keeps its press-time subject LOCALLY (queued-intent flag in the entry),
// the wire shape is identical.
export function cmdFocusDirectional(win: string, direction: string): WorldCommand | null {
    if (!DIRECTIONS.has(direction)) {
        return null;
    }
    return { op: "focus-directional", win, direction };
}
export function cmdMoveDirectional(win: string, direction: string, sameAxis: string): WorldCommand | null {
    if (!DIRECTIONS.has(direction)) {
        return null;
    }
    if (sameAxis !== "group-with-neighbor" && sameAxis !== "swap-with-neighbor") {
        return null;
    }
    return { op: "move-directional", win, direction, sameAxis };
}
export function cmdSendDirectional(win: string, direction: string, follow: boolean): WorldCommand | null {
    if (!DIRECTIONS.has(direction)) {
        return null;
    }
    return { op: "send-directional", win, direction, follow };
}
// Whole-workspace migration by direction only: the adapter names the
// direction; the core resolves the action source and its current view from
// the neutral report facts (actionForeground/actionCached). Legacy
// from/ws keys are deleted and refuse as unknown fields.
export function cmdMigrateDirectional(direction: string): WorldCommand | null {
    if (!DIRECTIONS.has(direction)) {
        return null;
    }
    return { op: "migrate-directional", direction };
}
export function cmdFocus(win: string): WorldCommand {
    return { op: "focus", win };
}

// Strict bootstrap/discovery reply parse: the core bootstrap shape with
// `ready:false`, WITHOUT the broker transport bindings (no capture has
// flown yet, so there is nothing to bind). Binds empty source, zero
// watermark, and zero clock so downstream code treats it uniformly. The
// 4MiB wire gate applies before JSON parsing.
export function parseDiscoveryReply(text: string): WorldReply | WorldRejection | null {
    if (utf8ByteLength(text) > WORLD_MAX_REPLY_BYTES) {
        return null;
    }
    let value: unknown;
    try {
        value = JSON.parse(text);
    } catch (error) {
        void error;
        return null;
    }
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        return null;
    }
    const r = value as Record<string, unknown>;
    if (r["v"] !== WORLD_CONTRACT_VERSION) {
        return null;
    }
    if (r["outcome"] === "rejected") {
        const parsed = parseWorldReply(text);
        return isWorldRejection(parsed) ? parsed : null;
    }
    if (typeof r["outcome"] === "string" || typeof r["ready"] !== "boolean") {
        return null;
    }
    // The bootstrap lane carries exactly the 24 core keys (no capture has
    // flown yet): parseCoreReply enforces the exact set and defaults the
    // absent transport bindings without validation, never a guess.
    const parsed = parseCoreReply(r, true);
    if (parsed === null || parsed.ready !== false) {
        return null;
    }
    return parsed;
}

// Strict reply parse: ready full-state shape, bounded rejection, or the
// queue/take/presentation lane shapes. Unknown fields on the core reply
// refuse; counters must be canonical decimal strings. v4 only: v3 refuses
// on the missing switchSettled/diagnostics lanes. The 4MiB wire gate
// applies before JSON parsing.
export function parseWorldReply(
    text: string,
): WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null {
    if (utf8ByteLength(text) > WORLD_MAX_REPLY_BYTES) {
        return null;
    }
    let value: unknown;
    try {
        value = JSON.parse(text);
    } catch (error) {
        void error;
        return null;
    }
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        return null;
    }
    const r = value as Record<string, unknown>;
    if (r["v"] !== WORLD_CONTRACT_VERSION) {
        return null;
    }
    const outcome = r["outcome"];
    if (outcome === "rejected") {
        // Genuine v4 broker rejection (`world_broker/wire.rs`, `bind_response`):
        // the core 5-key error plus the bound source watermark, clock,
        // and the broker-owned `gestureAssoc` / `gestureSettledAssoc`
        // (always null on rejections, never a fabricated binding). Missing
        // or non-null association refuses: the wire shape is exact, never
        // optional.
        if (!hasExactKeys(r, ["v", "outcome", "kind", "message", "gen", "source", "nativeInvalid", "clock", "gestureAssoc", "gestureSettledAssoc"])) {
            return null;
        }
        if (
            typeof r["kind"] !== "string" || typeof r["message"] !== "string" ||
            typeof r["gen"] !== "string" || typeof r["source"] !== "string" ||
            (r["source"] !== "" && !isCorrelationId(r["source"])) ||
            typeof r["nativeInvalid"] !== "string" || typeof r["clock"] !== "string" ||
            !isCanonicalU64(r["nativeInvalid"]) || !isCanonicalU64(r["clock"]) ||
            r["gestureAssoc"] !== null || r["gestureSettledAssoc"] !== null
        ) {
            return null;
        }
        return {
            outcome: "rejected", kind: r["kind"] as string, message: r["message"] as string, gen: r["gen"] as string,
            source: r["source"] as string, nativeInvalid: r["nativeInvalid"] as string,
            clock: r["clock"] as string,
        };
    }
    if (typeof outcome === "string") {
        return parseLaneReply(r, outcome);
    }
    return parseCoreReply(r, false);
}

function hasExactKeys(r: Record<string, unknown>, keys: ReadonlyArray<string>): boolean {
    const got = [...Object.keys(r)].sort();
    const want = [...keys].sort();
    return got.length === want.length && got.every((k, i) => k === want[i]);
}

function parseLaneReply(
    r: Record<string, unknown>,
    outcome: string,
): WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null {
    const gen = typeof r["gen"] === "string" ? (r["gen"] as string) : null;
    if (gen === null || !isGenerationId(gen)) {
        return null;
    }
    if (outcome === "queued" || outcome === "duplicate") {
        if (outcome === "duplicate" && r["client"] === undefined) {
            // Take-lane duplicate carries no client binding.
            if (!hasExactKeys(r, ["v", "outcome", "gen"])) {
                return null;
            }
            return { outcome: "duplicate", gen };
        }
        if (!hasExactKeys(r, ["v", "outcome", "gen", "client", "clientCmd", "globalCmd"])) {
            return null;
        }
        if (typeof r["client"] !== "string" || !isOpaqueId(r["client"])) {
            return null;
        }
        if (typeof r["clientCmd"] !== "string" || !isCanonicalU64(r["clientCmd"])) {
            return null;
        }
        const global = r["globalCmd"];
        if (!(typeof global === "string" || global === null)) {
            return null;
        }
        if (typeof global === "string" && !isCanonicalU64(global)) {
            return null;
        }
        return {
            outcome, gen, client: r["client"] as string, clientCmd: r["clientCmd"] as string,
            globalCmd: global,
        };
    }
    if (outcome === "pending") {
        if (!hasExactKeys(r, ["v", "outcome", "gen"])) {
            return null;
        }
        return { outcome: "pending", gen };
    }
    if (outcome === "ready") {
        if (!hasExactKeys(r, ["v", "outcome", "gen", "globalCmd", "result"])) {
            return null;
        }
        if (typeof r["globalCmd"] !== "string" || !isCanonicalU64(r["globalCmd"])) {
            return null;
        }
        let result: WorldReplyResult | null = null;
        try {
            result = parseResult(r["result"]);
        } catch (error) {
            void error;
            return null;
        }
        return { outcome: "ready", gen, globalCmd: r["globalCmd"] as string, result };
    }
    if (outcome === "failed") {
        if (!hasExactKeys(r, ["v", "outcome", "gen", "globalCmd", "kind", "message"])) {
            return null;
        }
        if (
            typeof r["globalCmd"] !== "string" || !isCanonicalU64(r["globalCmd"]) ||
            typeof r["kind"] !== "string" || typeof r["message"] !== "string"
        ) {
            return null;
        }
        return {
            outcome: "failed", gen, globalCmd: r["globalCmd"] as string,
            kind: r["kind"] as string, message: r["message"] as string,
        };
    }
    if (outcome === "presentation") {
        return parsePresentationReply(r, gen);
    }
    if (outcome === "wake" || outcome === "lease") {
        if (!hasExactKeys(r, ["v", "outcome", "gen", "cursor"])) {
            return null;
        }
        const cursor = r["cursor"];
        if (typeof cursor !== "string" || !isCanonicalU64(cursor)) {
            return null;
        }
        return { outcome, gen, cursor };
    }
    if (outcome === "superseded") {
        if (!hasExactKeys(r, ["v", "outcome", "gen"])) {
            return null;
        }
        return { outcome: "superseded", gen };
    }
    return null;
}

function parseScopeRow(e: unknown): WorldReplyScope {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("scope-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, ["scope", "auth", "reason"])) {
        throw new Error("scope-keys");
    }
    const scope = parseAuthorityScope(o["scope"]);
    const { auth, reason } = parseAuthorityPair(o, "auth", "reason");
    return { scope, auth, reason };
}

function parseWorkspaceRow(e: unknown): WorldReplyWorkspace {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("ws-keys");
    }
    const o = e as Record<string, unknown>;
    // Exact v4 workspace shape: id/out/bind/scope/order/mode/exist/hold
    // plus the optional explicit `trailing` marker (present only when
    // true; absent means false; present-but-false refuses).
    const keys = Object.keys(o);
    if (
        (keys.length !== 8 && keys.length !== 9) ||
        !("id" in o && "out" in o && "bind" in o && "scope" in o &&
            "order" in o && "mode" in o && "exist" in o && "hold" in o) ||
        (keys.length === 9 && o["trailing"] !== true)
    ) {
        throw new Error("ws-keys");
    }
    const bind = o["bind"];
    if (
        !isOpaqueId(o["id"]) || !isOpaqueId(o["out"]) ||
        (bind !== "" && !isOpaqueId(bind)) ||
        typeof o["order"] !== "number" || !Number.isInteger(o["order"]) || (o["order"] as number) < 0 ||
        (o["mode"] !== "tiled" && o["mode"] !== "floating") ||
        typeof o["exist"] !== "boolean" ||
        typeof o["hold"] !== "string" || !HOLD_OR_EMPTY.has(o["hold"] as string)
    ) {
        throw new Error("ws");
    }
    return {
        id: o["id"] as string, out: o["out"] as string, bind: bind as string,
        scope: parseAuthorityScope(o["scope"]),
        order: o["order"] as number, mode: o["mode"] as "tiled" | "floating",
        exist: o["exist"] as boolean, hold: o["hold"] as WorldHoldReason,
        trailing: keys.length === 9,
    };
}

function parseOutputRow(e: unknown): WorldReplyOutput {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("out-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, ["out", "view", "mode", "hold"])) {
        throw new Error("out-keys");
    }
    const view = o["view"];
    if (
        !isOpaqueId(o["out"]) ||
        (view !== "" && !isOpaqueId(view)) ||
        (o["mode"] !== "tiled" && o["mode"] !== "floating") ||
        typeof o["hold"] !== "string" || !HOLD_OR_EMPTY.has(o["hold"] as string)
    ) {
        throw new Error("out");
    }
    return {
        out: o["out"] as string, view: view as string,
        mode: o["mode"] as "tiled" | "floating", hold: o["hold"] as WorldHoldReason,
    };
}

// Core window row (exact v4, 18 keys): the actuator lane always carries
// the retained write tokens and the visibility/state lanes (possibly
// empty/null), never an absent key. Any unknown (retired or future) field
// refuses.
function parseVisibilityTarget(value: unknown): WorldReplyVisibility {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("visibility-keys");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["shown", "rev", "fallback"])) {
        throw new Error("visibility-keys");
    }
    if (
        typeof o["shown"] !== "boolean" || typeof o["rev"] !== "string" ||
        !isCanonicalU64(o["rev"] as string) || typeof o["fallback"] !== "boolean"
    ) {
        throw new Error("visibility");
    }
    // A show never carries hide-fallback permission.
    if ((o["shown"] as boolean) && (o["fallback"] as boolean)) {
        throw new Error("visibility-show-fallback");
    }
    return { shown: o["shown"] as boolean, rev: o["rev"] as string, fallback: o["fallback"] as boolean };
}

function parseStateTarget(value: unknown, allowAutomaticClear: boolean): WorldReplyStateTarget {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("state-keys");
    }
    const o = value as Record<string, unknown>;
    const requiredKeys = ["property", "value", "auth", "reason", "cmdSeq"];
    const hasAuto = allowAutomaticClear && "automaticClear" in o;
    const expectedKeys = hasAuto ? [...requiredKeys, "automaticClear"] : requiredKeys;
    if (!hasExactKeys(o, expectedKeys)) {
        throw new Error("state-keys");
    }
    if (typeof o["property"] !== "string" || !STATE_PROPERTIES.has(o["property"] as string)) {
        throw new Error("state-property");
    }
    if (typeof o["value"] !== "boolean") {
        throw new Error("state-value");
    }
    const property = o["property"] as WorldReplyStateTarget["property"];
    const targetValue = o["value"] as boolean;
    if (hasAuto) {
        if (o["automaticClear"] !== true || property !== "maximized" || targetValue !== false) {
            throw new Error("state-automatic-clear");
        }
    }
    const { auth, reason } = parseAuthorityPair(o, "auth", "reason");
    const base: WorldReplyStateTarget = {
        property,
        value: targetValue, auth, reason,
        cmdSeq: optU64orNull(o["cmdSeq"]),
    };
    if (hasAuto) {
        base.automaticClear = true;
    }
    return base;
}

// Presentation window keys: the shared row without the retained write token.
// The full core row adds `frame_op` on top.
const PRESENTATION_WINDOW_KEYS: ReadonlyArray<string> = [
    "win", "out", "ws", "alloc", "frame",
    "frame_auth", "frame_hold", "member_auth", "member_hold",
    "floating", "float_origin", "cmdSeq",
    "visibility", "visibility_auth", "visibility_hold", "state",
];
const FULL_WINDOW_KEYS: ReadonlyArray<string> = [...PRESENTATION_WINDOW_KEYS, "frame_op"];

// Shared row parse for every field except the retained float-placement token.
// `allowAutomaticClear` is true only for full core rows; the projection refuses
// automaticClear state targets through exact state keys.
function parseWindowFields(o: Record<string, unknown>, allowAutomaticClear: boolean): WorldPresentationWindow {
    if (
        !isOpaqueId(o["win"]) || !isOpaqueId(o["out"]) || !isOpaqueId(o["ws"]) ||
        typeof o["floating"] !== "boolean" ||
        (o["float_origin"] !== "" && o["float_origin"] !== "capacity")
    ) {
        throw new Error("win");
    }
    const alloc = o["alloc"];
    const frame = o["frame"];
    if (!(alloc === null || isCarriedRect(alloc)) || !(frame === null || isCarriedRect(frame))) {
        throw new Error("rect");
    }
    const framePair = parseAuthorityPair(o, "frame_auth", "frame_hold");
    const memberPair = parseAuthorityPair(o, "member_auth", "member_hold");
    const visibilityPair = parseAuthorityPair(o, "visibility_auth", "visibility_hold");
    const visibilityRaw = o["visibility"];
    const visibility = visibilityRaw === null ? null : parseVisibilityTarget(visibilityRaw);
    const stateRaw = o["state"];
    if (!Array.isArray(stateRaw) || stateRaw.length > MAX_STATE_TARGETS_PER_WINDOW) {
        throw new Error("state-count");
    }
    const seen = new Set<string>();
    const state = (stateRaw as ReadonlyArray<unknown>).map((item) => {
        const target = parseStateTarget(item, allowAutomaticClear);
        if (seen.has(target.property)) {
            throw new Error("state-target-count");
        }
        seen.add(target.property);
        return target;
    });
    return {
        win: o["win"] as string, out: o["out"] as string, ws: o["ws"] as string,
        alloc: (alloc as [number, number, number, number] | null) ?? null,
        frame: (frame as [number, number, number, number] | null) ?? null,
        frame_auth: framePair.auth, frame_hold: framePair.reason,
        member_auth: memberPair.auth, member_hold: memberPair.reason,
        floating: o["floating"] as boolean, float_origin: o["float_origin"] as "" | "capacity",
        cmdSeq: optU64orNull(o["cmdSeq"]),
        visibility,
        visibility_auth: visibilityPair.auth, visibility_hold: visibilityPair.reason,
        state,
    };
}

function parseWindowRow(e: unknown): WorldReplyWindow {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("win-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, FULL_WINDOW_KEYS)) {
        throw new Error("win-keys");
    }
    const frameOp = o["frame_op"];
    if (typeof frameOp !== "string" || (frameOp !== "" && !isOpaqueId(frameOp))) {
        throw new Error("win");
    }
    return Object.assign(parseWindowFields(o, true), { frame_op: frameOp });
}

// Presentation window row (ReadWorldPresentation): the projection strips the
// retained write tokens server-side, so the row carries exactly the shared
// row keys (no frame_op, no automaticClear state); any other key refuses.
function parsePresentationWindowRow(e: unknown): WorldPresentationWindow {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("win");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, PRESENTATION_WINDOW_KEYS)) {
        throw new Error("win-keys");
    }
    return parseWindowFields(o, false);
}

function parseTransferRow(e: unknown): WorldReplyTransfer {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("transfer-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, [
        "op", "kind", "win", "out", "ws", "follow", "held", "cmdSeq", "parent",
        "detachedDestination",
    ])) {
        throw new Error("transfer-keys");
    }
    // Required nullable detached destination. This host declares
    // `detachedFullscreenView:false` and has no detached grant driver, so
    // every non-null arm refuses without inspecting its shape; only the
    // explicit null spelling is accepted and consumed here.
    if (o["detachedDestination"] !== null) {
        throw new Error("tr-detached-destination");
    }
    const kind = o["kind"];
    const win = o["win"];
    // Window transfers name the subject; view/migration transfers carry "".
    if (kind === "window") {
        if (!isOpaqueId(win)) {
            throw new Error("tr-win");
        }
    } else if (kind === "view" || kind === "migration") {
        if (win !== "") {
            throw new Error("tr-win");
        }
    } else {
        throw new Error("tr-kind");
    }
    const parentRaw = o["parent"];
    const parent = parentRaw === null ? null : isOpaqueId(parentRaw) ? parentRaw : undefined;
    if (
        !isOpaqueId(o["op"]) || !isOpaqueId(o["out"]) || !isOpaqueId(o["ws"]) ||
        typeof o["follow"] !== "boolean" || typeof o["held"] !== "boolean" ||
        parent === undefined
    ) {
        throw new Error("tr");
    }
    return {
        op: o["op"] as string, kind: kind as WorldReplyTransfer["kind"], win: win as string,
        out: o["out"] as string, ws: o["ws"] as string,
        follow: o["follow"] as boolean, held: o["held"] as boolean,
        cmdSeq: optU64orNull(o["cmdSeq"]),
        parent,
    };
}

function parseAfterShownScope(value: unknown): WorldAfterShownScope {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("aftershown-scope");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["out", "ws"])) {
        throw new Error("aftershown-scope-keys");
    }
    if (!isOpaqueId(o["out"]) || !isOpaqueId(o["ws"])) {
        throw new Error("aftershown-scope-shape");
    }
    return { out: o["out"] as string, ws: o["ws"] as string };
}

function parseAfterShown(value: unknown): WorldAfterShown | null {
    if (value === null) {
        return null;
    }
    if (typeof value !== "object" || Array.isArray(value)) {
        throw new Error("aftershown");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["op", "obs", "members", "views", "selected", "departing"])) {
        throw new Error("aftershown-keys");
    }
    if (
        !isOpaqueId(o["op"]) ||
        typeof o["obs"] !== "string" || !isCanonicalU64(o["obs"] as string)
    ) {
        throw new Error("aftershown-shape");
    }
    const membersRaw = o["members"];
    if (!Array.isArray(membersRaw) || membersRaw.length > MAX_FOCUS_MEMBERS) {
        throw new Error("focus-members-over-cap");
    }
    const seenMembers = new Set<string>();
    const members: WorldAfterShownMember[] = (membersRaw as ReadonlyArray<unknown>).map((item) => {
        if (typeof item !== "object" || item === null || Array.isArray(item)) {
            throw new Error("focus-member");
        }
        const m = item as Record<string, unknown>;
        if (!hasExactKeys(m, ["win", "out", "ws", "frame"])) {
            throw new Error("focus-member-keys");
        }
        if (!isOpaqueId(m["win"]) || !isOpaqueId(m["out"]) || !isOpaqueId(m["ws"])) {
            throw new Error("focus-member-shape");
        }
        const frame = m["frame"];
        if (frame !== null && !isCarriedRect(frame)) {
            throw new Error("focus-member-frame");
        }
        const win = m["win"] as string;
        if (seenMembers.has(win)) {
            throw new Error("focus-duplicate-member");
        }
        seenMembers.add(win);
        return {
            win, out: m["out"] as string, ws: m["ws"] as string,
            frame: (frame ?? null) as [number, number, number, number] | null,
        };
    });
    const parseScopeList = (
        key: string, cap: number, overCap: string,
    ): WorldAfterShownScope[] => {
        const raw = o[key];
        if (!Array.isArray(raw) || raw.length > cap) {
            throw new Error(overCap);
        }
        const seen = new Set<string>();
        const out: WorldAfterShownScope[] = [];
        for (const item of raw as ReadonlyArray<unknown>) {
            const scope = parseAfterShownScope(item);
            const pair = `${scope.out}\u0000${scope.ws}`;
            if (seen.has(pair)) {
                throw new Error(key === "views" ? "focus-duplicate-view-output" : "focus-duplicate-scope");
            }
            seen.add(pair);
            out.push(scope);
        }
        return out;
    };
    const views = parseScopeList("views", MAX_FOCUS_VIEWS, "focus-views-over-cap");
    // View outputs must be unique (covered by the pair check plus an
    // output-level check mirroring the protocol decoder).
    const seenViewOut = new Set<string>();
    for (const v of views) {
        if (seenViewOut.has(v.out)) {
            throw new Error("focus-duplicate-view-output");
        }
        seenViewOut.add(v.out);
    }
    const selected = parseScopeList("selected", MAX_FOCUS_SELECTED, "focus-selected-over-cap");
    const departing = parseScopeList("departing", MAX_FOCUS_DEPARTING, "focus-departing-over-cap");
    const selectedPairs = new Set(selected.map((s) => `${s.out}\u0000${s.ws}`));
    for (const v of views) {
        if (!selectedPairs.has(`${v.out}\u0000${v.ws}`)) {
            throw new Error("focus-view-not-selected");
        }
    }
    return {
        op: o["op"] as string, obs: o["obs"] as string,
        members, views, selected, departing,
    };
}

// Retained focus request row: exactly
// {id,target,rev,cause,out,ws,cmdSeq,afterShown} with opaque
// identity/target/domain, a canonical issuing revision, the closed
// four-cause vocabulary and cross-field cmdSeq/afterShown rules. Null
// carries no focus intent. Anything else refuses the whole reply.
function parseFocusRequestRow(value: unknown): WorldFocusRequest | null {
    if (value === null) {
        return null;
    }
    if (typeof value !== "object" || Array.isArray(value)) {
        throw new Error("focus-request");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["id", "target", "rev", "cause", "out", "ws", "cmdSeq", "afterShown"])) {
        throw new Error("focus-request-keys");
    }
    if (
        !isOpaqueId(o["id"]) || !isOpaqueId(o["target"]) ||
        typeof o["rev"] !== "string" || !isCanonicalU64(o["rev"] as string) ||
        typeof o["cause"] !== "string" || !FOCUS_CAUSES.has(o["cause"] as string) ||
        !isOpaqueId(o["out"]) || !isOpaqueId(o["ws"])
    ) {
        throw new Error("focus-request-shape");
    }
    const explicit = (o["cause"] as string) === "explicit-command";
    const cmdSeq = optU64orNull(o["cmdSeq"]);
    if (explicit !== (cmdSeq !== null)) {
        throw new Error("focus-request-cmdseq-mismatch");
    }
    const afterShown = parseAfterShown(o["afterShown"]);
    if (afterShown !== null && !explicit) {
        throw new Error("focus-request-aftershown-non-explicit");
    }
    return {
        id: o["id"] as string, target: o["target"] as string, rev: o["rev"] as string,
        cause: o["cause"] as WorldFocusRequest["cause"],
        out: o["out"] as string, ws: o["ws"] as string,
        cmdSeq, afterShown,
    };
}

function rosterObject(value: unknown, keys: readonly string[]): Record<string, unknown> {
    if (value === null || typeof value !== "object" || Array.isArray(value) ||
        !hasExactKeys(value as Record<string, unknown>, keys)) {
        throw new Error("roster-keys");
    }
    return value as Record<string, unknown>;
}

function rosterArray<T>(value: unknown, max: number, parse: (row: unknown) => T, key: (row: T) => string): T[] {
    if (!Array.isArray(value) || value.length > max) {
        throw new Error("roster-count");
    }
    const seen = new Set<string>();
    const rows: T[] = [];
    for (const row of value as unknown[]) {
        const parsed = parse(row);
        const id = key(parsed);
        if (seen.has(id)) throw new Error("roster-duplicate");
        seen.add(id);
        rows.push(parsed);
    }
    return rows;
}

function rosterIds(value: unknown, max: number): string[] {
    return rosterArray(value, max, reqOpaqueId, (id) => id);
}

function rosterU64(value: unknown): string {
    if (!isCanonicalU64(value)) throw new Error("roster-counter");
    return value;
}

function rosterCorrelation(value: unknown): string {
    if (!isCorrelationId(value)) throw new Error("roster-correlation");
    return value;
}

function rosterGeneration(value: unknown): string {
    if (!isGenerationId(value)) throw new Error("roster-generation");
    return value;
}

function parseRosterSlot(value: unknown): WorldRosterSlot {
    if ((value as { kind?: unknown } | null)?.kind === "existing") {
        const r = rosterObject(value, ["kind", "native"]);
        return { kind: "existing", native: reqOpaqueId(r["native"]) };
    }
    const r = rosterObject(value, ["kind", "step"]);
    if (r["kind"] !== "append") throw new Error("roster-slot");
    return { kind: "append", step: rosterCorrelation(r["step"]) };
}

function parseRosterHome(value: unknown): WorldRosterHome {
    const r = rosterObject(value, ["out", "native"]);
    return { out: reqOpaqueId(r["out"]), native: reqOpaqueId(r["native"]) };
}

function parseRosterProjections(value: unknown, maxRows: number): WorldRosterProjection[] {
    return rosterArray(value, MAX_REPLY_OUTPUTS, (row) => {
        const r = rosterObject(row, ["out", "rows"]);
        return { out: reqOpaqueId(r["out"]), rows: rosterIds(r["rows"], maxRows) };
    }, (row) => row.out);
}

function parseRosterPlan(value: unknown): WorldRosterPlan {
    const r = rosterObject(value, ["op", "gen", "rev", "obs", "baseline", "currents", "occupants",
        "projections", "slots", "members", "views", "removals", "focus"]);
    const b = rosterObject(r["baseline"], ["epoch", "order", "projections"]);
    const order = rosterIds(b["order"], MAX_ROSTER_NATIVE);
    const baseline = { epoch: rosterU64(b["epoch"]), order, projections: parseRosterProjections(b["projections"], order.length) };
    const currents = rosterArray(r["currents"], MAX_REPLY_OUTPUTS, parseRosterHome, (row) => row.out);
    const occupied = new Set<string>();
    const occupants = rosterArray(r["occupants"], MAX_ROSTER_NATIVE, (row) => {
        const o = rosterObject(row, ["native", "windows"]);
        const native = reqOpaqueId(o["native"]);
        if (!order.includes(native)) throw new Error("roster-occupant-slot");
        const entries = rosterArray(o["windows"], MAX_REPLY_WINDOWS - occupied.size, (entry) => {
            const w = rosterObject(entry, ["win", "out"]);
            const win = reqOpaqueId(w["win"]);
            if (occupied.has(win)) throw new Error("roster-duplicate-occupant");
            occupied.add(win);
            return { win, out: reqOpaqueId(w["out"]) };
        }, (entry) => entry.win);
        return { native, windows: entries };
    }, (row) => row.native);
    const slots = rosterArray(r["slots"], MAX_ROSTER_NATIVE, parseRosterSlot,
        (slot) => slot.kind === "existing" ? `n:${slot.native}` : `s:${slot.step}`);
    const projections = parseRosterProjections(r["projections"], slots.length);
    const members = rosterArray(r["members"], MAX_REPLY_WINDOWS, (row) => {
        const m = rosterObject(row, ["step", "win", "before", "out", "target", "deps"]);
        return {
            step: rosterCorrelation(m["step"]), win: reqOpaqueId(m["win"]), before: parseRosterHome(m["before"]),
            out: reqOpaqueId(m["out"]), target: parseRosterSlot(m["target"]), deps: rosterIds(m["deps"], MAX_ROSTER_STEPS),
        };
    }, (row) => row.win);
    const views = rosterArray(r["views"], MAX_REPLY_OUTPUTS, (row) => {
        const v = rosterObject(row, ["step", "out", "before", "target", "deps"]);
        return {
            step: rosterCorrelation(v["step"]), out: reqOpaqueId(v["out"]), before: reqOpaqueId(v["before"]),
            target: parseRosterSlot(v["target"]), deps: rosterIds(v["deps"], MAX_ROSTER_STEPS),
        };
    }, (row) => row.out);
    const removals = rosterArray(r["removals"], MAX_ROSTER_NATIVE, (row) => {
        const d = rosterObject(row, ["step", "native", "deps"]);
        return { step: rosterCorrelation(d["step"]), native: reqOpaqueId(d["native"]), deps: rosterIds(d["deps"], MAX_ROSTER_STEPS) };
    }, (row) => row.native);
    const steps = new Set<string>();
    const addStep = (step: string, deps: readonly string[]): void => {
        if (steps.has(step) || !deps.every((dep) => steps.has(dep))) throw new Error("roster-step-order");
        steps.add(step);
    };
    const retained = new Set<string>();
    const append = new Set<string>();
    let previous = -1;
    for (const slot of slots) {
        if (slot.kind === "append") {
            addStep(slot.step, []);
            append.add(slot.step);
        } else {
            const index = order.indexOf(slot.native);
            if (append.size > 0 || index <= previous) throw new Error("roster-slot-order");
            previous = index;
            retained.add(slot.native);
        }
    }
    const currentByOutput = new Map(currents.map((row) => [row.out, row.native]));
    if (currents.some((row) => !order.includes(row.native))) throw new Error("roster-current");
    const addTarget = (step: string, deps: readonly string[], target: WorldRosterSlot): void => {
        const allowed = target.kind === "existing" ? retained.has(target.native) :
            append.has(target.step) && deps.includes(target.step);
        if (!allowed) throw new Error("roster-target");
        addStep(step, deps);
    };
    for (const row of members) {
        if (!order.includes(row.before.native) ||
            (row.out === row.before.out && row.target.kind === "existing" && row.target.native === row.before.native)) {
            throw new Error("roster-member-preimage");
        }
        addTarget(row.step, row.deps, row.target);
    }
    for (const row of views) {
        if (currentByOutput.get(row.out) !== row.before || (row.target.kind === "existing" && row.target.native === row.before)) {
            throw new Error("roster-view-preimage");
        }
        addTarget(row.step, row.deps, row.target);
    }
    for (const row of removals) {
        if (!order.includes(row.native) || retained.has(row.native)) throw new Error("roster-removal");
        addStep(row.step, row.deps);
    }
    if (retained.size + removals.length !== order.length) throw new Error("roster-partition");
    return {
        op: rosterCorrelation(r["op"]), gen: rosterGeneration(r["gen"]), rev: rosterU64(r["rev"]), obs: rosterU64(r["obs"]),
        baseline, currents, occupants, projections, slots, members, views, removals, focus: parseFocusRequestRow(r["focus"]),
    };
}

function encodeRosterReadback(value: WorldRosterReadback | null): string {
    if (value === null) return "null";
    const esc = encodeV4String;
    switch (value.kind) {
        case "order": {
            const r = rosterObject(value, ["kind", "order"]);
            return `{"kind":"order","order":[${rosterIds(r["order"], MAX_ROSTER_NATIVE).map(esc).join(",")}]}`;
        }
        case "home": {
            const r = rosterObject(value, ["kind", "out", "native"]);
            return `{"kind":"home","out":${esc(reqOpaqueId(r["out"]))},"native":${esc(reqOpaqueId(r["native"]))}}`;
        }
        case "current": {
            const r = rosterObject(value, ["kind", "native"]);
            return `{"kind":"current","native":${esc(reqOpaqueId(r["native"]))}}`;
        }
        default: throw new Error("roster-readback");
    }
}

export function worldRosterAppendedNative(before: readonly string[], after: readonly string[]): string | null {
    const native = after[before.length];
    return native !== undefined && after.length === before.length + 1 && !before.includes(native) &&
        before.every((id, index) => after[index] === id) ? native : null;
}

function isWorldRosterRemoval(before: readonly string[], after: readonly string[]): boolean {
    if (after.length === 0 || before.length !== after.length + 1) return false;
    let i = 0;
    for (const native of before) if (after[i] === native) i++;
    return i === after.length;
}

export function encodeV4RosterFeedback(value: WorldRosterFeedback): string | null {
    try {
        const esc = encodeV4String;
        const f = rosterObject(value, ["op", "gen", "rev", "steps"]);
        const steps = rosterArray(f["steps"], MAX_ROSTER_STEPS, (row) => {
            const r = rosterObject(row, ["step", "status", "before", "after"]);
            const { before, after, status } = r as unknown as WorldRosterStepFeedback;
            const pre = encodeRosterReadback(before);
            const post = encodeRosterReadback(after);
            if (status === "appended") {
                if (before?.kind !== "order" || after?.kind !== "order" ||
                    worldRosterAppendedNative(before.order, after.order) === null) throw new Error("roster-append");
            } else if (status === "applied") {
                const changed = (before?.kind === "order" && after?.kind === "order" &&
                    isWorldRosterRemoval(before.order, after.order)) ||
                    (before?.kind === "home" && after?.kind === "home" &&
                        (before.out !== after.out || before.native !== after.native)) ||
                    (before?.kind === "current" && after?.kind === "current" && before.native !== after.native);
                if (!changed) throw new Error("roster-transition");
            } else if (status !== "refused" || (before !== null && after !== null && before.kind !== after.kind)) {
                throw new Error("roster-status");
            }
            const step = rosterCorrelation(r["step"]);
            return { step, bytes: `{"step":${esc(step)},"status":${esc(status)},"before":${pre},"after":${post}}` };
        }, (row) => row.step);
        return `{"op":${esc(rosterCorrelation(f["op"]))},"gen":${esc(rosterGeneration(f["gen"]))},` +
            `"rev":${esc(rosterU64(f["rev"]))},"steps":[${steps.map((row) => row.bytes).join(",")}]}`;
    } catch (_error) {
        return null;
    }
}

function parseOperationSettledRow(e: unknown): WorldReplyOperationSettlement {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("op-settled-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, ["win", "kind", "op", "outcome", "cause"])) {
        throw new Error("op-settled-keys");
    }
    if (
        !isOpaqueId(o["win"]) ||
        (o["kind"] !== "clear" && o["kind"] !== "float") ||
        !isOpaqueId(o["op"]) ||
        typeof o["outcome"] !== "string" || !OPERATION_OUTCOMES.has(o["outcome"] as string) ||
        typeof o["cause"] !== "string"
    ) {
        throw new Error("op-settled");
    }
    const kind = o["kind"] as "clear" | "float";
    const outcome = o["outcome"] as WorldReplyOperationSettlement["outcome"];
    const expectedKind = FLOAT_OPERATION_OUTCOMES.has(outcome) ? "float" : "clear";
    if (kind !== expectedKind) {
        throw new Error("op-settled-kind");
    }
    const cause = o["cause"] as string;
    if (cause !== "" && !REJECT_KINDS.has(cause) && !OPERATION_NARROW_CAUSES.has(cause)) {
        throw new Error("op-settled-cause");
    }
    return {
        win: o["win"] as string, kind, op: o["op"] as string, outcome, cause,
    };
}

function parseSwitchEventRow(e: unknown): WorldReplySwitchEvent {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("switch-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, ["out", "op", "outcome", "failed", "focus", "fallback"])) {
        throw new Error("switch-keys");
    }
    if (
        !isOpaqueId(o["out"]) ||
        !isOpaqueId(o["op"]) ||
        typeof o["outcome"] !== "string" || !SWITCH_OUTCOMES.has(o["outcome"] as string) ||
        typeof o["focus"] !== "string" || !SWITCH_FOCUS.has(o["focus"] as string) ||
        typeof o["fallback"] !== "boolean"
    ) {
        throw new Error("switch");
    }
    const failedRaw = o["failed"];
    if (!Array.isArray(failedRaw) || failedRaw.length > MAX_REPLY_WINDOWS) {
        throw new Error("switch-failed");
    }
    const failed = (failedRaw as ReadonlyArray<unknown>).map((item) => reqOpaqueId(item));
    return {
        out: o["out"] as string,
        op: o["op"] as string, outcome: o["outcome"] as WorldReplySwitchEvent["outcome"],
        failed, focus: o["focus"] as WorldReplySwitchEvent["focus"],
        fallback: o["fallback"] as boolean,
    };
}

function parseDiagnosticRow(e: unknown): WorldReplyDiagnostic {
    if (typeof e !== "object" || e === null || Array.isArray(e)) {
        throw new Error("diagnostic-keys");
    }
    const o = e as Record<string, unknown>;
    if (!hasExactKeys(o, ["scope", "row", "id", "kind"])) {
        throw new Error("diagnostic-keys");
    }
    if (
        typeof o["row"] !== "string" || !DIAGNOSTIC_ROWS.has(o["row"] as string) ||
        (o["id"] !== null && !isOpaqueId(o["id"])) ||
        typeof o["kind"] !== "string" || !DIAGNOSTIC_KINDS.has(o["kind"] as string)
    ) {
        throw new Error("diagnostic");
    }
    return {
        scope: parseAuthorityScope(o["scope"]),
        row: o["row"] as WorldReplyDiagnostic["row"],
        id: o["id"] as string | null,
        kind: o["kind"] as WorldReplyDiagnostic["kind"],
    };
}

// Explicit native creation desire row: exactly {op,ws,out}, all non-empty
// strings. Unknown keys refuse like every other core row.
function parseNativeCreationRow(e: unknown): WorldNativeCreation {
    const o = e as Record<string, unknown>;
    if (Object.keys(o).length !== 3 || !("op" in o && "ws" in o && "out" in o)) {
        throw new Error("creation-keys");
    }
    if (typeof o["op"] !== "string" || typeof o["ws"] !== "string" || typeof o["out"] !== "string") {
        throw new Error("creation");
    }
    const op = o["op"] as string;
    const ws = o["ws"] as string;
    const out = o["out"] as string;
    if (op === "" || ws === "" || out === "") {
        throw new Error("creation-empty");
    }
    return { op, ws, out };
}

// Retained intent desire from the core (v4 `intentDesired` lane): one
// authoritative current target per window lifetime. String means exact
// saved bytes, null means explicit desired slot absence, missing row
// carries no storage authority and never deletes. The adapter never
// interprets `data`. Exact two-key rows, opaque subject,
// null-or-`<=1024`-UTF-8-byte data, no duplicate subjects, at most 10000
// rows (mirrors the core lane caps).
export interface WorldIntentDesire {
    readonly win: string;
    readonly data: string | null;
}

const MAX_INTENT_DESIRED = 10000;
const MAX_INTENT_DATA_BYTES = 1024;

export function parseIntentDesired(value: unknown): WorldIntentDesire[] | null {
    if (!Array.isArray(value) || value.length > MAX_INTENT_DESIRED) {
        return null;
    }
    const seen = new Set<string>();
    const out: WorldIntentDesire[] = [];
    for (const item of value) {
        if (typeof item !== "object" || item === null || Array.isArray(item)) {
            return null;
        }
        const o = item as Record<string, unknown>;
        if (Object.keys(o).length !== 2 || !("win" in o && "data" in o)) {
            return null;
        }
        if (!isOpaqueId(o["win"])) {
            return null;
        }
        const data = o["data"];
        if (data !== null && typeof data !== "string") {
            return null;
        }
        if (typeof data === "string" && utf8ByteLength(data) > MAX_INTENT_DATA_BYTES) {
            return null;
        }
        const win = o["win"] as string;
        if (seen.has(win)) {
            return null;
        }
        seen.add(win);
        out.push({ win, data: data as string | null });
    }
    return out;
}

// Exact v4 core reply shape: the 23 core keys the Rust canonical encoder
// emits (including the required opaque `intentDesired`, `switchSettled`,
// and `diagnostics` lanes), plus source/nativeInvalid/clock/gestureAssoc
// on the bound (capture) lane. Any unknown key refuses, and a
// present-but-malformed `intentDesired` lane refuses the whole reply. The
// bootstrap lane (no capture flown yet) carries exactly the 23 core keys;
// the bindings default without validation.
const CORE_REPLY_KEYS = ["v", "adapter", "gen", "req", "obs", "rev", "ready", "consumed",
    "scopes", "workspaces", "outputs", "windows", "transfers", "focusRequest", "dragPreview",
    "gestureSettled", "operationSettled", "nativeCreations", "warpRequest", "presentation",
    "intentDesired", "switchSettled", "diagnostics"] as const;
const BOUND_REPLY_KEYS = [...CORE_REPLY_KEYS, "source", "nativeInvalid", "clock", "gestureAssoc", "gestureSettledAssoc"] as const;
const ROSTER_REPLY_KEYS = [...BOUND_REPLY_KEYS, "rosterPlan"] as const;

// Strict retained warp-request parse: null carries no warp intent. Any
// present object must be closed over exactly
// {id,target,rev,out,ws,point,pointerBaseline}: opaque id/target/out/ws, a
// canonical issuing revision, a carried integer point, and a null or
// canonical pointer baseline. Anything else refuses the whole reply.
function parseWarpRequest(value: unknown): WorldWarpRequest | null {
    if (value === null) {
        return null;
    }
    if (typeof value !== "object" || Array.isArray(value)) {
        throw new Error("warp");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["id", "target", "rev", "out", "ws", "point", "pointerBaseline"])) {
        throw new Error("warp");
    }
    const id = o["id"];
    const target = o["target"];
    const rev = o["rev"];
    const out = o["out"];
    const ws = o["ws"];
    if (
        !isOpaqueId(id) || !isOpaqueId(target) || !isCanonicalU64(rev) ||
        !isOpaqueId(out) || !isOpaqueId(ws)
    ) {
        throw new Error("warp");
    }
    const rawPoint = o["point"];
    if (!Array.isArray(rawPoint) || rawPoint.length !== 2) {
        throw new Error("warp");
    }
    const pair = rawPoint as ReadonlyArray<unknown>;
    if (
        typeof pair[0] !== "number" || !Number.isInteger(pair[0] as number) ||
        typeof pair[1] !== "number" || !Number.isInteger(pair[1] as number) ||
        !isCarriedPoint(pair[0] as number, pair[1] as number)
    ) {
        throw new Error("warp");
    }
    const rawBaseline = o["pointerBaseline"];
    let pointerBaseline: string | null;
    if (rawBaseline === null) {
        pointerBaseline = null;
    } else if (isCanonicalU64(rawBaseline)) {
        pointerBaseline = rawBaseline;
    } else {
        throw new Error("warp");
    }
    return {
        id,
        target,
        rev,
        out,
        ws,
        point: [pair[0] as number, pair[1] as number],
        pointerBaseline,
    };
}

function parseCoreReply(r: Record<string, unknown>, allowUnbound: boolean): WorldReply | null {
    const hasRoster = Object.prototype.hasOwnProperty.call(r, "rosterPlan");
    const hasInline = Object.prototype.hasOwnProperty.call(r, "inlineResults");
    // Capture-only broker lane: discovery never carries it. Both ready
    // and pre-ready bound captures can carry a nonempty positional batch.
    if (hasInline && allowUnbound) {
        return null;
    }
    const base = allowUnbound ? CORE_REPLY_KEYS : hasRoster ? ROSTER_REPLY_KEYS : BOUND_REPLY_KEYS;
    const want = hasInline ? [...base, "inlineResults"] : base;
    if (!hasExactKeys(r, want)) {
        return null;
    }
    const inlineRaw = r["inlineResults"];
    if (
        hasInline &&
        (!Array.isArray(inlineRaw) || inlineRaw.length < 1 || inlineRaw.length > MAX_INLINE_COMMANDS)
    ) {
        return null;
    }
    const str = (k: string): string | null => (typeof r[k] === "string" ? (r[k] as string) : null);
    const adapter = str("adapter");
    const gen = str("gen");
    const req = str("req");
    const obs = str("obs");
    const rev = str("rev");
    // Transport bindings are absent on the bootstrap reply (no capture has
    // flown yet): unbound reads default without validation, never a guess.
    const source = str("source") ?? (allowUnbound ? "" : null);
    const nativeInvalid = str("nativeInvalid") ?? (allowUnbound ? "0" : null);
    const clock = str("clock") ?? (allowUnbound ? "0" : null);
    if (
        adapter === null || !isOpaqueId(adapter) ||
        gen === null || !isGenerationId(gen) ||
        req === null || !isCorrelationId(req) ||
        obs === null || !isCanonicalU64(obs) ||
        rev === null || !isCanonicalU64(rev) ||
        source === null ||
        (!allowUnbound && source === "") ||
        (source !== "" && !isCorrelationId(source)) ||
        nativeInvalid === null || !isCanonicalU64(nativeInvalid) ||
        clock === null || !isCanonicalU64(clock) ||
        typeof r["ready"] !== "boolean" ||
        typeof r["consumed"] !== "boolean"
    ) {
        return null;
    }
    const arr = (k: string): ReadonlyArray<unknown> | null => {
        const v = r[k];
        return Array.isArray(v) ? (v as ReadonlyArray<unknown>) : null;
    };
    const scopesRaw = arr("scopes");
    const wsRaw = arr("workspaces");
    const outRaw = arr("outputs");
    const winRaw = arr("windows");
    const trRaw = arr("transfers");
    const opSettledRaw = arr("operationSettled");
    const creationsRaw = arr("nativeCreations");
    const switchRaw = arr("switchSettled");
    const diagRaw = arr("diagnostics");
    if (!scopesRaw || !wsRaw || !outRaw || !winRaw || !trRaw || !opSettledRaw || !creationsRaw || !switchRaw || !diagRaw) {
        return null;
    }
    if (
        scopesRaw.length > MAX_REPLY_SCOPES || wsRaw.length > MAX_REPLY_WORKSPACES ||
        outRaw.length > MAX_REPLY_OUTPUTS || winRaw.length > MAX_REPLY_WINDOWS ||
        trRaw.length > MAX_REPLY_TRANSFERS ||
        opSettledRaw.length > MAX_REPLY_OPERATIONS || creationsRaw.length > MAX_REPLY_NATIVE_CREATIONS ||
        switchRaw.length > MAX_REPLY_SWITCH_EVENTS || diagRaw.length > MAX_REPLY_DIAGNOSTICS
    ) {
        return null;
    }
    const unique = <T>(rows: T[], key: (row: T) => string, err: string): void => {
        const seen = new Set<string>();
        for (const row of rows) {
            const k = key(row);
            if (seen.has(k)) {
                throw new Error(err);
            }
            seen.add(k);
        }
    };
    try {
        const rosterPlan = hasRoster ? parseRosterPlan(r["rosterPlan"]) : undefined;
        if (rosterPlan !== undefined && (!r["ready"] || rosterPlan.gen !== gen ||
            compareU64(rosterPlan.rev, rev) > 0 || compareU64(rosterPlan.obs, obs) > 0)) {
            return null;
        }
        const scopes: WorldReplyScope[] = scopesRaw.map(parseScopeRow);
        unique(scopes, (s) => s.scope.kind === "output" ? `out:${s.scope.out}` : `ws:${s.scope.out}:${s.scope.ws}`, "duplicate-scope");
        const workspaces: WorldReplyWorkspace[] = wsRaw.map(parseWorkspaceRow);
        unique(workspaces, (w) => `${w.out}:${w.id}`, "duplicate-workspace");
        const outputs: WorldReplyOutput[] = outRaw.map(parseOutputRow);
        unique(outputs, (o) => o.out, "duplicate-output");
        const windows: WorldReplyWindow[] = winRaw.map(parseWindowRow);
        unique(windows, (w) => w.win, "duplicate-window");
        const transfers: WorldReplyTransfer[] = trRaw.map(parseTransferRow);
        // Retained View identity is `(op,out)`: one operation may switch
        // distinct outputs. Every other kind keeps operation identity, so
        // an equal pair, a repeated non-view operation, or any mix of view
        // and non-view rows sharing one operation refuses.
        const transferKindByOp = new Map<string, WorldReplyTransfer["kind"]>();
        const seenViewPair = new Set<string>();
        for (const t of transfers) {
            const prior = transferKindByOp.get(t.op);
            if (t.kind === "view") {
                if (prior !== undefined && prior !== "view") {
                    throw new Error("duplicate-transfer");
                }
                const pair = `${t.op}\u0000${t.out}`;
                if (seenViewPair.has(pair)) {
                    throw new Error("duplicate-transfer");
                }
                seenViewPair.add(pair);
                transferKindByOp.set(t.op, "view");
            } else {
                if (prior !== undefined) {
                    throw new Error("duplicate-transfer");
                }
                transferKindByOp.set(t.op, t.kind);
            }
        }
        const operationSettled: WorldReplyOperationSettlement[] = opSettledRaw.map(parseOperationSettledRow);
        unique(operationSettled, (o) => `${o.win}\u0000${o.kind}`, "duplicate-operation");
        const nativeCreations: WorldNativeCreation[] = creationsRaw.map(parseNativeCreationRow);
        unique(nativeCreations, (c) => c.op, "duplicate-native-creation");
        const switchSettled: WorldReplySwitchEvent[] = switchRaw.map(parseSwitchEventRow);
        unique(switchSettled, (s) => s.out, "duplicate-switch");
        // Diagnostics are independent evidence rows: no dedup.
        const diagnostics: WorldReplyDiagnostic[] = diagRaw.map(parseDiagnosticRow);
        // Capture-local positional outcomes: the same closed command-result
        // decoder as the external take lane. Cross-row operation correlation
        // and ready/pre-ready admission stay controller policy.
        const inlineResults = hasInline
            ? (inlineRaw as ReadonlyArray<unknown>).map(parseInlineResult)
            : undefined;
        // Required nullable retained focus request: null carries
        // no focus intent; a row carries the opaque identity, frozen target
        // and domain, immutable issuing revision, closed cause, originating
        // command correlation and frozen selection dependencies. Missing or
        // malformed refuses.
        const focusRequest = parseFocusRequestRow(r["focusRequest"]);
        // Required nullable retained active drag preview: null or the exact
        // protocol object {id, rev, domainOut, domainWs, sourceOut, sourceWs,
        // rect, hover, win}. Missing or malformed refuses.
        const dragPreview = parseDragPreview(r["dragPreview"]);
        const gestureRaw = r["gestureSettled"];
        let gestureSettled: WorldReply["gestureSettled"] = null;
        if (gestureRaw !== null && gestureRaw !== undefined) {
            if (typeof gestureRaw !== "object" || Array.isArray(gestureRaw)) {
                throw new Error("gesture-settled");
            }
            const g = gestureRaw as Record<string, unknown>;
            if (!hasExactKeys(g, ["id", "committed"])) {
                throw new Error("gesture-settled");
            }
            if (typeof g["id"] !== "string" || !isCanonicalU64(g["id"] as string)) {
                throw new Error("gesture-settled-id");
            }
            if (typeof g["committed"] !== "boolean") {
                throw new Error("gesture-settled");
            }
            gestureSettled = { id: g["id"] as string, committed: g["committed"] as boolean };
        }
        // Broker-only bound actuator associations: null on omitted/bootstrap
        // lanes, otherwise exactly {instance, serial, coreId} with canonical
        // counters. Malformed shapes refuse like any other binding.
        const parseGestureAssoc = (
            raw: unknown,
            missingErr: string,
            badErr: string,
        ): { instance: string; serial: string; coreId: string } | null => {
            if (raw === undefined) {
                if (!allowUnbound) {
                    throw new Error(missingErr);
                }
                return null;
            }
            if (raw === null) {
                return null;
            }
            if (typeof raw !== "object" || Array.isArray(raw)) {
                throw new Error(badErr);
            }
            const a = raw as Record<string, unknown>;
            if (!hasExactKeys(a, ["instance", "serial", "coreId"])) {
                throw new Error(badErr);
            }
            if (
                typeof a["instance"] !== "string" || (a["instance"] as string) === "" ||
                typeof a["serial"] !== "string" || !isCanonicalU64(a["serial"] as string) ||
                typeof a["coreId"] !== "string" || !isCanonicalU64(a["coreId"] as string) ||
                (a["coreId"] as string) === "0"
            ) {
                throw new Error(badErr);
            }
            return {
                instance: a["instance"] as string,
                serial: a["serial"] as string,
                coreId: a["coreId"] as string,
            };
        };
        const gestureAssoc = parseGestureAssoc(r["gestureAssoc"], "gesture-assoc-missing", "gesture-assoc");
        const gestureSettledAssoc = parseGestureAssoc(
            r["gestureSettledAssoc"],
            "gesture-settled-assoc-missing",
            "gesture-settled-assoc",
        );
        const warpRequest = parseWarpRequest(r["warpRequest"]);
        const presentation = parsePresentation(r["presentation"]);
        // Accepted core intent desire: the required v4 lane; malformed
        // refuses the whole reply.
        const intentDesired = parseIntentDesired(r["intentDesired"]);
        if (intentDesired === null) {
            throw new Error("intent-desired");
        }
        return {
            adapter, gen, req, obs, rev,
            ready: r["ready"] as boolean, consumed: r["consumed"] as boolean,
            scopes, workspaces, outputs, windows, transfers, focusRequest, dragPreview,
            gestureSettled, gestureAssoc, gestureSettledAssoc, operationSettled, nativeCreations, warpRequest, intentDesired, presentation,
            switchSettled, diagnostics,
            source, nativeInvalid, clock,
            ...(inlineResults === undefined ? {} : { inlineResults }),
            ...(rosterPlan === undefined ? {} : { rosterPlan }),
        };
    } catch (error) {
        void error;
        return null;
    }
}

const UNDERLAY_HIDE_REASONS = new Set([
    "disabled", "minimized", "maximized", "fullscreen", "floating",
    "pending", "diverged", "root-leaf", "focus-changed", "no-group",
    "idle", "suspended", "unrepresentable",
]);

// Shared renderer-read presentation core: foreground, border, and underlay.
// The projection and the full core reply parse these exactly.
function parsePresentationCore(o: Record<string, unknown>): WorldPresentationProjection {
    if (
        typeof o["foreground"] !== "string" ||
        (o["foreground"] as string) !== "" && !isOpaqueId(o["foreground"])
    ) {
        throw new Error("presentation-foreground");
    }
    const borderRaw = o["border"];
    const border = parsePresentationBorder(borderRaw);
    const underlayRaw = o["underlay"];
    if (typeof underlayRaw !== "object" || underlayRaw === null || Array.isArray(underlayRaw)) {
        throw new Error("presentation-underlay");
    }
    const u = underlayRaw as Record<string, unknown>;
    if (u["status"] !== "found" && u["status"] !== "hidden") {
        throw new Error("presentation-underlay-status");
    }
    let underlay: WorldPresentation["underlay"];
    if (u["status"] === "found") {
        if (!hasExactKeys(u, ["status", "reason", "baseRev", "homeOut", "homeWs", "group", "leaf", "win", "union", "outer", "members"])) {
            throw new Error("presentation-underlay-keys");
        }
        if (
            u["reason"] !== "" || typeof u["baseRev"] !== "string" || !isCanonicalU64(u["baseRev"] as string) ||
            !isOpaqueId(u["homeOut"]) || !isOpaqueId(u["homeWs"]) ||
            !isOpaqueId(u["group"]) || !isOpaqueId(u["leaf"]) || !isOpaqueId(u["win"])
        ) {
            throw new Error("presentation-underlay-found");
        }
        const union = u["union"];
        const outer = u["outer"];
        if (!isCarriedRect(union) || !isCarriedRect(outer)) {
            throw new Error("presentation-underlay-rect");
        }
        const membersRaw = u["members"];
        if (!Array.isArray(membersRaw) || membersRaw.length > MAX_REPLY_WINDOWS) {
            throw new Error("presentation-underlay-members");
        }
        const members = (membersRaw as ReadonlyArray<unknown>).map((m) => {
            if (typeof m !== "object" || m === null || Array.isArray(m)) {
                throw new Error("presentation-underlay-member");
            }
            const e = m as Record<string, unknown>;
            if (!hasExactKeys(e, ["leaf", "win", "rect"])) {
                throw new Error("presentation-underlay-member-keys");
            }
            if (!isOpaqueId(e["leaf"]) || !isOpaqueId(e["win"]) || !isCarriedRect(e["rect"])) {
                throw new Error("presentation-underlay-member-shape");
            }
            return {
                leaf: e["leaf"] as string, win: e["win"] as string,
                rect: e["rect"] as [number, number, number, number],
            };
        });
        underlay = {
            status: "found", reason: "",
            baseRev: u["baseRev"] as string,
            homeOut: u["homeOut"] as string, homeWs: u["homeWs"] as string,
            group: u["group"] as string, leaf: u["leaf"] as string, win: u["win"] as string,
            union: union as [number, number, number, number],
            outer: outer as [number, number, number, number],
            members,
        };
    } else {
        if (!hasExactKeys(u, ["status", "reason", "baseRev"])) {
            throw new Error("presentation-underlay-keys");
        }
        if (typeof u["reason"] !== "string" || !UNDERLAY_HIDE_REASONS.has(u["reason"] as string)) {
            throw new Error("presentation-underlay-reason");
        }
        const baseRev = u["baseRev"];
        if (!(baseRev === null || (typeof baseRev === "string" && isCanonicalU64(baseRev)))) {
            throw new Error("presentation-underlay-base");
        }
        underlay = {
            status: "hidden", reason: u["reason"] as WorldPresentationUnderlay extends { status: "hidden"; reason: infer R } ? R : never,
            baseRev: (baseRev as string | null) ?? null,
        };
    }
    return { foreground: o["foreground"] as string, border, underlay };
}

// Full core presentation: the shared core plus the revision, suspension
// verdict, and pager.
function parsePresentation(value: unknown): WorldPresentation {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("presentation");
    }
    const o = value as Record<string, unknown>;
    const { foreground, border, underlay } = parsePresentationCore(o);
    const pagerRaw = o["pager"];
    if (!Array.isArray(pagerRaw) || pagerRaw.length > MAX_REPLY_OUTPUTS) {
        throw new Error("presentation-pager");
    }
    const pager = (pagerRaw as ReadonlyArray<unknown>).map((s) => {
        if (typeof s !== "object" || s === null || Array.isArray(s)) {
            throw new Error("presentation-pager-out");
        }
        const e = s as Record<string, unknown>;
        if (!hasExactKeys(e, ["out", "workspaces"]) || !isOpaqueId(e["out"])) {
            throw new Error("presentation-pager-out-id");
        }
        const wsRaw = e["workspaces"];
        if (!Array.isArray(wsRaw) || wsRaw.length > MAX_REPLY_WORKSPACES) {
            throw new Error("presentation-pager-ws");
        }
        const workspaces = (wsRaw as ReadonlyArray<unknown>).map((w) => {
            if (typeof w !== "object" || w === null || Array.isArray(w)) {
                throw new Error("presentation-pager-ws-row");
            }
            const r = w as Record<string, unknown>;
            const wsKeys = Object.keys(r);
            if (
                (wsKeys.length !== 7 && wsKeys.length !== 8) ||
                !("id" in r && "ordinal" in r && "label" in r && "current" in r &&
                    "occupied" in r && "containsFocused" in r && "windows" in r) ||
                (wsKeys.length === 8 && r["trailing"] !== true)
            ) {
                throw new Error("presentation-pager-ws-keys");
            }
            if (
                !isOpaqueId(r["id"]) || typeof r["ordinal"] !== "number" ||
                !Number.isInteger(r["ordinal"] as number) || (r["ordinal"] as number) < 0 ||
                (r["ordinal"] as number) > 4294967295 ||
                typeof r["label"] !== "string" ||
                typeof r["current"] !== "boolean" || typeof r["occupied"] !== "boolean" ||
                typeof r["containsFocused"] !== "boolean"
            ) {
                throw new Error("presentation-pager-ws-shape");
            }
            const winsRaw = r["windows"];
            if (!Array.isArray(winsRaw) || winsRaw.length > MAX_REPLY_WINDOWS) {
                throw new Error("presentation-pager-wins");
            }
            const windows = (winsRaw as ReadonlyArray<unknown>).map((x) => {
                if (typeof x !== "object" || x === null || Array.isArray(x)) {
                    throw new Error("presentation-pager-win");
                }
                const z = x as Record<string, unknown>;
                if (!hasExactKeys(z, ["win", "frame"]) || !isOpaqueId(z["win"]) || !isCarriedRect(z["frame"])) {
                    throw new Error("presentation-pager-win-shape");
                }
                return { win: z["win"] as string, frame: z["frame"] as [number, number, number, number] };
            });
            return {
                id: r["id"] as string, ordinal: r["ordinal"] as number, label: r["label"] as string,
                current: r["current"] as boolean, occupied: r["occupied"] as boolean,
                containsFocused: r["containsFocused"] as boolean,
                trailing: wsKeys.length === 8, windows,
            };
        });
        return { out: e["out"] as string, workspaces };
    });
    if (
        (Object.keys(o).length !== 5 && Object.keys(o).length !== 6) ||
        !["foreground", "rev", "border", "underlay", "pager"].every((k) => k in o) ||
        (Object.keys(o).length === 6 && !("suspendedOutput" in o))
    ) {
        throw new Error("presentation-keys");
    }
    if (typeof o["rev"] !== "string" || !isCanonicalU64(o["rev"] as string)) {
        throw new Error("presentation-rev");
    }
    // suspendedOutput is required-or-absent: an absent key fills null, an
    // explicit null (or any non-id) refuses.
    // The handshake's nonOverlayPager capability does not change this
    // reply shape. KWin declares false, so core omits the suspended screen.
    let suspendedOutput: string | null = null;
    if ("suspendedOutput" in o) {
        const suspendedRaw = o["suspendedOutput"];
        if (typeof suspendedRaw !== "string" || !isOpaqueId(suspendedRaw)) {
            throw new Error("presentation-suspended");
        }
        suspendedOutput = suspendedRaw;
    }
    return {
        foreground,
        rev: o["rev"] as string,
        suspendedOutput,
        border,
        underlay,
        pager,
    };
}

// Projection presentation (ReadWorldPresentation): exactly the renderer-read
// {foreground, border, underlay}. The core reply's revision, suspension
// verdict, and pager are not projected; any extra key refuses.
function parsePresentationProjection(value: unknown): WorldPresentationProjection {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("presentation");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["foreground", "border", "underlay"])) {
        throw new Error("presentation-keys");
    }
    return parsePresentationCore(o);
}

// Presentation-lane reply (ReadWorldPresentation): the exact cached
// projection shape `project_reply` plus the serving generation, the read
// correlation, and the causal coverage, bound by `project_read`: exactly
// {v,outcome,gen,req,rev,obs,coveredInstance,coveredInvalid,windows,
// presentation,preview}. No scope, workspace, or output rows, no core
// transport bindings (adapter/source/nativeInvalid/clock), no readiness/
// consumed flags, no one-shot lanes (result, transfers, effects, gesture/
// operation settlement, warp), and no retained write tokens (window rows
// carry no frame_op and no automaticClear state; any carried token refuses).
// Window rows share the core row parser minus the token. `presentation` is
// exactly {foreground, border, underlay}. `preview` is the trimmed
// renderer-only drop preview (carried paint `rect`, mover-home source,
// insertion-neighbor window, plus the producing-gesture identity or nulls
// when unproven) or null; any other shape refuses. `coveredInstance`/
// `coveredInvalid` are the causal witness the cached capture covered (nulls
// when unproven); non-null values must be an opaque instance and a canonical
// counter.
function parsePreview(value: unknown): WorldPreview | null {
    if (value === null) {
        return null;
    }
    if (typeof value !== "object" || Array.isArray(value)) {
        throw new Error("presentation-preview");
    }
    const o = value as Record<string, unknown>;
    if (
        Object.keys(o).length !== 6 ||
        !("rect" in o && "sourceOut" in o && "sourceWs" in o && "win" in o &&
            "producerInstance" in o && "producerSerial" in o)
    ) {
        throw new Error("presentation-preview-keys");
    }
    if (!isCarriedRect(o["rect"])) {
        throw new Error("presentation-preview-rect");
    }
    if (!isOpaqueId(o["sourceOut"]) || !isOpaqueId(o["sourceWs"]) || !isOpaqueId(o["win"])) {
        throw new Error("presentation-preview-id");
    }
    const producerInstance = o["producerInstance"];
    const producerSerial = o["producerSerial"];
    if (producerInstance !== null && !isOpaqueId(producerInstance)) {
        throw new Error("presentation-preview-producer");
    }
    if (
        producerSerial !== null &&
        (typeof producerSerial !== "string" || !isCanonicalU64(producerSerial) || producerSerial === "0")
    ) {
        throw new Error("presentation-preview-producer");
    }
    if ((producerInstance === null) !== (producerSerial === null)) {
        throw new Error("presentation-preview-producer");
    }
    return {
        rect: o["rect"] as [number, number, number, number],
        sourceOut: o["sourceOut"] as string,
        sourceWs: o["sourceWs"] as string,
        win: o["win"] as string,
        producerInstance: producerInstance as string | null,
        producerSerial: producerSerial as string | null,
    };
}
function parsePresentationReply(r: Record<string, unknown>, gen: string): WorldPresentationReply | null {
    if (!hasExactKeys(r, ["v", "outcome", "gen", "req", "rev", "obs", "coveredInstance", "coveredInvalid", "windows", "presentation", "preview"])) {
        return null;
    }
    if (r["outcome"] !== "presentation" || r["gen"] !== gen) {
        return null;
    }
    if (typeof r["req"] !== "string" || !isCorrelationId(r["req"] as string)) {
        return null;
    }
    const rev = r["rev"];
    const obs = r["obs"];
    if (typeof rev !== "string" || !isCanonicalU64(rev) || typeof obs !== "string" || !isCanonicalU64(obs)) {
        return null;
    }
    const coveredInstance = r["coveredInstance"];
    const coveredInvalid = r["coveredInvalid"];
    if (coveredInstance !== null && !isOpaqueId(coveredInstance)) {
        return null;
    }
    if (coveredInvalid !== null && (typeof coveredInvalid !== "string" || !isCanonicalU64(coveredInvalid))) {
        return null;
    }
    if ((coveredInstance === null) !== (coveredInvalid === null)) {
        return null;
    }
    const winRaw = r["windows"];
    if (!Array.isArray(winRaw)) {
        return null;
    }
    try {
        const windows = (winRaw as ReadonlyArray<unknown>).map(parsePresentationWindowRow);
        const presentation = parsePresentationProjection(r["presentation"]);
        const preview = parsePreview(r["preview"]);
        return {
            outcome: "presentation", gen, req: r["req"] as string, rev, obs,
            coveredInstance: coveredInstance as string | null,
            coveredInvalid: coveredInvalid as string | null,
            windows, presentation, preview,
        };
    } catch (error) {
        void error;
        return null;
    }
}

// ReadWorldPresentation request builder: the read-only presentation query
// carries only the contract version and the caller-minted read correlation
// (`req`). No generation (the serving generation binds server-side and the
// reply fences it), no one-shot, write, or result lanes.
export function buildPresentationReadRequest(req: string): string | null {
    if (!isCorrelationId(req)) {
        return null;
    }
    return JSON.stringify({ v: WORLD_CONTRACT_VERSION, req });
}

const RESULT_OPS = new Set(["toggle-float", "maximize", "directional", "rejected", "migrate-workspace"]);
const DIRECTIONAL_CAUSES = new Set(["no-target", "unknown-window", "focus-present", "no-source", "no-adjacent-output"]);

// Strict retained dragPreview parse (mirrors tiler-protocol
// decode_drag_preview): null means no active preview; any present object
// must carry exact keys {id, rev, domainOut, domainWs, sourceOut, sourceWs,
// rect, hover, win} with canonical quoted u64 id/rev and valid geometry/hover.
function parseDragPreview(value: unknown): WorldDragPreview | null {
    if (value === null) {
        return null;
    }
    if (value === undefined || typeof value !== "object" || Array.isArray(value)) {
        throw new Error("drag-preview");
    }
    const o = value as Record<string, unknown>;
    if (!hasExactKeys(o, ["id", "rev", "domainOut", "domainWs", "sourceOut", "sourceWs", "rect", "hover", "win"])) {
        throw new Error("drag-preview-keys");
    }
    const id = (v: unknown): string => {
        if (!isOpaqueId(v)) {
            throw new Error("drag-preview-id");
        }
        return v as string;
    };
    const rect = (v: unknown): [number, number, number, number] => {
        if (!isCarriedRect(v)) {
            throw new Error("drag-preview-rect");
        }
        return v;
    };
    const u64 = (v: unknown): string => {
        if (typeof v !== "string" || !isCanonicalU64(v)) {
            throw new Error("drag-preview-u64");
        }
        return v;
    };
    const hoverRaw = o["hover"];
    let hover: WorldDragHover | null = null;
    if (hoverRaw !== null) {
        if (typeof hoverRaw !== "object" || Array.isArray(hoverRaw)) {
            throw new Error("drag-preview-hover");
        }
        const h = hoverRaw as Record<string, unknown>;
        if (!hasExactKeys(h, ["domainOut", "domainWs", "leaf", "win", "rev", "prior", "priorOut", "priorWs"])) {
            throw new Error("drag-preview-hover-keys");
        }
        const priorRaw = h["prior"];
        let prior: { group: string; edge: "left" | "right" | "top" | "bottom" | "center" } | null = null;
        if (priorRaw !== null) {
            if (typeof priorRaw !== "object" || Array.isArray(priorRaw)) {
                throw new Error("drag-preview-prior");
            }
            const p = priorRaw as Record<string, unknown>;
            if (!hasExactKeys(p, ["group", "edge"])) {
                throw new Error("drag-preview-prior-keys");
            }
            const edge = p["edge"];
            if (typeof edge !== "string" || !DRAG_EDGES.has(edge)) {
                throw new Error("drag-preview-prior-edge");
            }
            prior = { group: id(p["group"]), edge: edge as "left" | "right" | "top" | "bottom" | "center" };
        }
        hover = {
            domainOut: id(h["domainOut"]), domainWs: id(h["domainWs"]),
            leaf: id(h["leaf"]), win: id(h["win"]), rev: u64(h["rev"]),
            prior, priorOut: id(h["priorOut"]), priorWs: id(h["priorWs"]),
        };
    }
    return {
        id: u64(o["id"]),
        rev: u64(o["rev"]),
        domainOut: id(o["domainOut"]),
        domainWs: id(o["domainWs"]),
        sourceOut: id(o["sourceOut"]),
        sourceWs: id(o["sourceWs"]),
        rect: rect(o["rect"]),
        hover,
        win: id(o["win"]),
    };
}

// Strict TakeCommandResult parse (mirrors tiler-core
// world_report::CommandResult without DragPreview): null means the snapshot
// alone is the outcome; any present object must match its op shape
// exactly, with exact key sets.
function parseResult(value: unknown): WorldReplyResult | null {
    if (value === null) {
        return null;
    }
    if (value === undefined || typeof value !== "object" || Array.isArray(value)) {
        throw new Error("result");
    }
    const o = value as Record<string, unknown>;
    const op = o["op"];
    if (typeof op !== "string" || !RESULT_OPS.has(op)) {
        throw new Error("result-op");
    }
    const id = (v: unknown): string => {
        if (!isOpaqueId(v)) {
            throw new Error("result-id");
        }
        return v as string;
    };
    if (op === "toggle-float") {
        const keys = Object.keys(o);
        // Explicit-tile no-space retry marker: present only when true;
        // present-but-false refuses.
        if (
            (keys.length !== 3 && keys.length !== 4) ||
            !("op" in o && "win" in o && "rect" in o) ||
            (keys.length === 4 && o["noSpace"] !== true)
        ) {
            throw new Error("result-float-keys");
        }
        const rectRaw = o["rect"];
        if (rectRaw !== null && !isCarriedRect(rectRaw)) {
            throw new Error("result-rect");
        }
        return {
            op: "toggle-float", win: id(o["win"]),
            rect: (rectRaw as [number, number, number, number] | null) ?? null,
            noSpace: keys.length === 4,
        };
    }
    if (op === "maximize") {
        if (!hasExactKeys(o, ["op", "win", "maximized", "clearFullscreen", "wasMaximized"])) {
            throw new Error("result-maximize-keys");
        }
        const maximized = o["maximized"];
        const clearFullscreen = o["clearFullscreen"];
        const wasMaximized = o["wasMaximized"];
        if (typeof maximized !== "boolean" || typeof clearFullscreen !== "boolean" || typeof wasMaximized !== "boolean") {
            throw new Error("result-maximize");
        }
        return {
            op: "maximize", win: id(o["win"]),
            maximized, clearFullscreen, wasMaximized,
        };
    }
    if (op === "directional") {
        if (!hasExactKeys(o, ["op", "outcome", "win", "rect", "cause"])) {
            throw new Error("result-directional-keys");
        }
        if (typeof o["outcome"] !== "string") {
            throw new Error("result-directional-outcome");
        }
        const outcome = o["outcome"];
        if (
            outcome !== "focus-refused-floating" && outcome !== "move-refused-floating" &&
            outcome !== "focus-refused-workspace-floating" && outcome !== "move-refused-workspace-floating" &&
            outcome !== "move-refused-fullscreen" && outcome !== "focus-refused-maximize" &&
            outcome !== "focus-float-retained" && outcome !== "focus-unfocused-retained" &&
            outcome !== "focus-float-refused-stale" && outcome !== "move-float-refused-stale" &&
            outcome !== "move-float-refused-invalid-geometry" && outcome !== "move-float-refused-constraints" &&
            outcome !== "move-float-unknown-output" && outcome !== "focus-float-applied" &&
            outcome !== "move-float-applied" && outcome !== "move-maximize-clear"
        ) {
            throw new Error("result-directional-outcome");
        }
        const winRaw = o["win"];
        if (winRaw !== null && !isOpaqueId(winRaw)) {
            throw new Error("result-directional-win");
        }
        const rectRaw = o["rect"];
        if (rectRaw !== null && !isCarriedRect(rectRaw)) {
            throw new Error("result-rect");
        }
        const causeRaw = o["cause"];
        if (causeRaw !== null && (typeof causeRaw !== "string" || !DIRECTIONAL_CAUSES.has(causeRaw))) {
            throw new Error("result-directional-cause");
        }
        return {
            op: "directional",
            outcome: outcome as Extract<WorldReplyResult, { op: "directional" }>["outcome"],
            win: winRaw as string | null,
            rect: rectRaw as [number, number, number, number] | null,
            cause: causeRaw as Extract<WorldReplyResult, { op: "directional" }>["cause"],
        };
    }
    if (op === "rejected") {
        if (!hasExactKeys(o, ["op", "kind"])) {
            throw new Error("result-rejected-keys");
        }
        if (typeof o["kind"] !== "string" || !REJECT_KINDS.has(o["kind"] as string)) {
            throw new Error("result-kind");
        }
        return { op: "rejected", kind: o["kind"] as WorldRejectKind };
    }
    // migrate-workspace
    if (!hasExactKeys(o, ["op", "direction", "sourceOut", "sourceWs", "targetOut", "targetWs", "members", "floats"])) {
        throw new Error("result-migration-keys");
    }
    if (typeof o["direction"] !== "string" || !DIRECTIONS.has(o["direction"] as string)) {
        throw new Error("result-direction");
    }
    const membersRaw = o["members"];
    if (!Array.isArray(membersRaw) || membersRaw.length > MAX_REPLY_WINDOWS) {
        throw new Error("result-members");
    }
    const members = (membersRaw as ReadonlyArray<unknown>).map((m) => id(m));
    const floats = o["floats"];
    if (typeof floats !== "number" || !Number.isInteger(floats) || floats < 0) {
        throw new Error("result-floats");
    }
    return {
        op: "migrate-workspace", direction: o["direction"] as string,
        sourceOut: id(o["sourceOut"]), sourceWs: id(o["sourceWs"]),
        targetOut: id(o["targetOut"]), targetWs: id(o["targetWs"]),
        members, floats,
    };
}

// Strict capture-local positional outcome (broker
// world_reply_write::write_inline_result): one closed row per input position.
// `ready` carries exactly outcome+result with the same closed command-result
// decoder as the take lane (null means the snapshot alone is the outcome);
// `failed` carries string kind+message; `not-run` carries only its outcome.
// Unknown keys or outcomes refuse the whole reply.
function parseInlineResult(value: unknown): WorldInlineResult {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        throw new Error("inline-result");
    }
    const o = value as Record<string, unknown>;
    const outcome = o["outcome"];
    if (outcome === "ready") {
        if (!hasExactKeys(o, ["outcome", "result"])) {
            throw new Error("inline-result-ready-keys");
        }
        return { outcome: "ready", result: parseResult(o["result"]) };
    }
    if (outcome === "failed") {
        if (!hasExactKeys(o, ["outcome", "kind", "message"])) {
            throw new Error("inline-result-failed-keys");
        }
        if (typeof o["kind"] !== "string" || typeof o["message"] !== "string") {
            throw new Error("inline-result-failed");
        }
        return { outcome: "failed", kind: o["kind"] as string, message: o["message"] as string };
    }
    if (outcome === "not-run") {
        if (!hasExactKeys(o, ["outcome"])) {
            throw new Error("inline-result-not-run-keys");
        }
        return { outcome: "not-run" };
    }
    throw new Error("inline-result-outcome");
}

export function isWorldRejection(
    value: WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null,
): value is WorldRejection {
    return (
        value !== null &&
        (value as WorldRejection).kind !== undefined &&
        (value as { outcome?: unknown }).outcome === "rejected"
    );
}

// Narrow a parsed reply to the core full-state shape (bootstrap or
// capture): present rev with no lane outcome. Rejections and the
// queue/take/presentation lanes never satisfy this.
export function isCoreWorldReply(
    value: WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null,
): value is WorldReply {
    return (
        value !== null &&
        (value as { rev?: unknown }).rev !== undefined &&
        (value as { outcome?: unknown }).outcome === undefined
    );
}

export function isWorldQueueReply(    value: WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null,
): value is WorldQueueReply {
    if (value === null) {
        return false;
    }
    const outcome = (value as { outcome?: unknown }).outcome;
    return outcome === "queued" || (outcome === "duplicate" && (value as { client?: unknown }).client !== undefined);
}

// Narrow a parsed reply to the presentation lane (ReadWorldPresentation):
// snapshot plus presentation plus the renderer-only drop preview. Any
// other lane (including rejections) never satisfies this.
export function isWorldPresentationReply(
    value: WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null,
): value is WorldPresentationReply {
    if (value === null) {
        return false;
    }
    return (value as { outcome?: unknown }).outcome === "presentation";
}

// Narrow a parsed reply to the wait lane (WaitWorldWake): wake, lease, or
// superseded. Any other lane (including rejections) never satisfies this.
export function isWorldWaitReply(
    value: WorldReply | WorldRejection | WorldQueueReply | WorldTakeReply | WorldPresentationReply | WorldWaitReply | null,
): value is WorldWaitReply {
    if (value === null) {
        return false;
    }
    const outcome = (value as { outcome?: unknown }).outcome;
    return outcome === "wake" || outcome === "lease" || outcome === "superseded";
}

// Strict envelope builders mirror `world_broker/{discovery,wire}.rs`. The
// inner report carries no broker-owned keys; the envelope binds the
// discovery-bound adapter, the serving generation, the fresh per-capture
// source correlation plus its per-lifetime monotonic capture sequence
// (canonical decimal u64, 1-based), and the local native-invalidation
// watermark.
export function buildDiscoveryRequest(adapter: string, req: string): string {
    return `{"v":${WORLD_CONTRACT_VERSION},"adapter":${JSON.stringify(adapter)},"req":${JSON.stringify(req)}}`;
}

// Strict capture envelope builder. `inlineCommandsJson` is the
// caller-serialized raw v4 command array; when provided it rides as the
// trailing `inlineCommands` field after `report`. Absent (undefined or
// null) omits the field and retains the pre-inline envelope bytes exactly.
export function buildCaptureEnvelope(
    adapter: string,
    gen: string,
    source: string,
    sourceSeq: string,
    nativeInvalid: string,
    innerReportJson: string,
    inlineCommandsJson?: string | null,
): string {
    const inline = inlineCommandsJson === undefined || inlineCommandsJson === null
        ? ""
        : `,"inlineCommands":${inlineCommandsJson}`;
    return `{"v":${WORLD_CONTRACT_VERSION},"adapter":${JSON.stringify(adapter)},"gen":${JSON.stringify(gen)},` +
        `"source":${JSON.stringify(source)},"sourceSeq":${JSON.stringify(sourceSeq)},"nativeInvalid":${JSON.stringify(nativeInvalid)},"report":${innerReportJson}${inline}}`;
}

export function buildQueueRequest(client: string, gen: string, clientCmd: string, command: WorldCommand): string {
    return `{"v":${WORLD_CONTRACT_VERSION},"gen":${JSON.stringify(gen)},"client":${JSON.stringify(client)},"clientCmd":${JSON.stringify(clientCmd)},"command":${JSON.stringify(command)}}`;
}

export function buildTakeRequest(client: string, gen: string, clientCmd: string): string {
    return `{"v":${WORLD_CONTRACT_VERSION},"gen":${JSON.stringify(gen)},"client":${JSON.stringify(client)},"clientCmd":${JSON.stringify(clientCmd)}}`;
}

// Strict wait envelope (`world_broker/wire.rs`, `parse_wait_request`): the
// discovery-bound producer lifetime, the serving generation, the waiter
// correlation fencing stale completions, and the last delivered wake
// cursor (canonical decimal u64, "0" before the first wake).
export function buildWaitRequest(adapter: string, gen: string, nonce: string, cursor: string): string {
    return `{"v":${WORLD_CONTRACT_VERSION},"gen":${JSON.stringify(gen)},"adapter":${JSON.stringify(adapter)},"nonce":${JSON.stringify(nonce)},"cursor":${JSON.stringify(cursor)}}`;
}

// ---------------------------------------------------------------------------
// World v4 report producer (strict v4, single wire route).
//
// The inner report carries NO broker-owned namespace (adapter, gen, obs,
// reqSeq, req, cmdSeq, command, monotonicMs): the broker stamps those and
// carrying any of them refuses as unknown-field. The inner report carries
// no legacy classification verdicts and no v3 raw lane (screens/windows
// shapes below are the v4 native facts; retired keys such as floating,
// fitExcluded, fixedAuto, observedWs, mode, views, hostOwned, predicate,
// floatIntent, or birthClear refuse or hold server-side and are never
// emitted). Optional lanes the producer does not populate (frame/
// member/view/clear/creation attempts, gestureIngress, primary) are
// omitted, never nulled: omission backfills the observation-only default.
// The normative `cursorHit` observed fact rides only when the captured
// `cursorWindow` windowAt identity resolves to this report's final
// emitted windows; the raw lane still rides for the broker (see below).
// Capture-only raw lanes (nativeGesture, cursorWindow,
// nativeInvalidWitness) ride for the broker to validate and strip before
// the strict decode; absent keys pass through.
//
// Canonical bytes mirror tiler-core world_sizing/world_report plus
// tiler-protocol world_protocol exactly: table key order, compact JSON
// without insignificant whitespace, `"`/`\` escapes, every C0 control as
// lowercase `\u00xx`, all other characters passed through. In particular
// the producer NEVER relies on JSON.stringify for string escaping: the
// KWin JSON.stringify short escapes (`\b \t \n \f \r`) are LIVE-unproved
// and would differ from the canonical writer, so the exact writer below
// is used for every string. Scale is exactly 1 on the KWin logical
// coordinate space (never a device-pixel ratio); every other producer
// number is an integer, spelled decimally. Any value that cannot be
// spelled canonically fails closed: the builder returns null and the
// entry must not transmit.
// ---------------------------------------------------------------------------

const V4_STRING_HEX = "0123456789abcdef";

// Canonical v4 string writer: byte-identical to the Rust canonical
// writers over the wire alphabet. `"` and `\` use short escapes, every
// C0 control spells lowercase `\u00xx` (including the five controls
// JSON.stringify would spell short: \b \t \n \f \r), all other
// characters pass through verbatim.
export function encodeV4String(value: string): string {
    let out = '"';
    for (let i = 0; i < value.length; i += 1) {
        const c = value.charCodeAt(i);
        if (c === 34) {
            out += '\\"';
        } else if (c === 92) {
            out += "\\\\";
        } else if (c < 32) {
            out += `\\u00${V4_STRING_HEX[(c >> 4) & 15] as string}${V4_STRING_HEX[c & 15] as string}`;
        } else {
            out += value.charAt(i);
        }
    }
    return `${out}"`;
}

// Canonical v4 integer writer: finite safe integers spell decimally
// (shortest round-trip, no exponent, -0 spells "0"). Anything else
// (non-numbers, non-integers, non-finite, unsafe) has no canonical
// spelling and fails closed as null.
function encodeV4Int(value: unknown): string | null {
    if (typeof value !== "number" || !Number.isSafeInteger(value)) {
        return null;
    }
    return value === 0 ? "0" : String(value);
}

function encodeV4Bool(value: boolean): string {
    return value ? "true" : "false";
}

function encodeV4NullableBool(value: boolean | null): string {
    return value === null ? "null" : encodeV4Bool(value);
}

function encodeV4NullableId(value: string | null): string | null {
    if (value === null) {
        return "null";
    }
    return isOpaqueId(value) ? encodeV4String(value) : null;
}

function encodeV4EmptyOrId(value: string): string | null {
    if (value === "") {
        return '""';
    }
    return isOpaqueId(value) ? encodeV4String(value) : null;
}

function encodeV4Rect(rect: { x: number; y: number; w: number; h: number } | null): string | null {
    if (rect === null) {
        return "null";
    }
    const x = encodeV4Int(rect.x);
    const y = encodeV4Int(rect.y);
    const w = encodeV4Int(rect.w);
    const h = encodeV4Int(rect.h);
    return x === null || y === null || w === null || h === null ? null : `[${x},${y},${w},${h}]`;
}

const V4_WINDOW_TYPES = new Set([
    "normal", "dialog", "sheet", "utility", "desktop", "dock",
    "menu", "tooltip", "notification", "splash", "other",
]);

function encodeV4WindowRow(w: RawWindowFact, hostOwned: boolean, shown: boolean): string | null {
    if (!isOpaqueId(w.win) || !isOpaqueId(w.out)) {
        return null;
    }
    const rect = encodeV4Rect(w.rectV4);
    const hints = encodeV4Hints(w.hintsV4);
    if (rect === null || hints === null) {
        return null;
    }
    const owner = w.transientFor;
    if (owner !== null && !isOpaqueId(owner)) {
        return null;
    }
    if (!V4_WINDOW_TYPES.has(w.windowType)) {
        return null;
    }
    for (const text of [w.role, w.appId, w.processId, w.class, w.title]) {
        if (text !== null && typeof text !== "string") {
            return null;
        }
    }
    // The minimized/hidden flags prove false; the private show-desktop
    // flag is not script-readable. True needs the same-capture positive
    // windowAt witness; neither a missing hit nor being on the selected
    // desktop alone proves visibility.
    const visible: boolean | null = (w.minimized || w.hidden) ? false : (shown ? true : null);
    const esc = encodeV4String;
    const maximized = w.maximizeMode !== 0;
    let row = `{"win":${esc(w.win)},"out":${esc(w.out)},"rect":${rect},` +
        `"fullscreen":${encodeV4Bool(w.fullScreen)},"maximized":${encodeV4Bool(maximized)},` +
        `"sticky":${encodeV4Bool(w.onAllDesktops)},"minimized":${encodeV4Bool(w.minimized)},` +
        `"hints":${hints},`;
    if (hostOwned && w.nativeWsV4 !== null) {
        if (!isOpaqueId(w.nativeWsV4)) {
            return null;
        }
        row += `"nativeWs":${esc(w.nativeWsV4)},`;
    }
    row += `"hostHidden":${encodeV4Bool(w.hidden)},` +
        `"privileged":null,"managed":${encodeV4Bool(w.managed)},` +
        `"acceptsInput":${encodeV4Bool(w.wantsInput)},` +
        `"activationInhibited":null,"toolWindow":null,"owned":null,` +
        `"transient":${encodeV4Bool(w.transient)},"modal":${encodeV4Bool(w.modal)},` +
        `"resizable":${encodeV4NullableBool(w.resizable)},` +
        `"above":${encodeV4NullableBool(w.above)},"below":${encodeV4NullableBool(w.below)},` +
        `"owner":${owner === null ? "null" : esc(owner)},"parent":null,` +
        `"role":${w.role === null ? "null" : esc(w.role)},` +
        `"appId":${w.appId === null ? "null" : esc(w.appId)},` +
        `"executable":null,` +
        `"processId":${w.processId === null ? "null" : esc(w.processId)},` +
        `"class":${w.class === null ? "null" : esc(w.class)},` +
        `"title":${w.title === null ? "null" : esc(w.title)},` +
        `"type":${esc(w.windowType)},` +
        `"activationPolicy":null,"layer":null,"shellSurface":null,` +
        `"fullscreenOwner":null,"fullscreenExitable":${encodeV4NullableBool(w.fullScreenable)},` +
        `"suppressionAvailable":false,` +
        `"visibility":{"visible":${encodeV4NullableBool(visible)},"suppressionOwned":false},` +
        `"detachedSurface":null}`;
    return row;
}

function encodeV4RectTuple(rect: readonly [number, number, number, number] | null): string | null {
    if (rect === null) {
        return "null";
    }
    const x = encodeV4Int(rect[0]);
    const y = encodeV4Int(rect[1]);
    const w = encodeV4Int(rect[2]);
    const h = encodeV4Int(rect[3]);
    return x === null || y === null || w === null || h === null ? null : `[${x},${y},${w},${h}]`;
}
function encodeV4Hints(hints: {
    minW: number | null; minH: number | null; maxW: number | null; maxH: number | null;
} | null): string | null {
    if (hints === null) {
        return "null";
    }
    const bound = (b: number | null): string | null => (b === null ? "null" : encodeV4Int(b));
    const minW = bound(hints.minW);
    const minH = bound(hints.minH);
    const maxW = bound(hints.maxW);
    const maxH = bound(hints.maxH);
    return minW === null || minH === null || maxW === null || maxH === null
        ? null
        : `{"minW":${minW},"minH":${minH},"maxW":${maxW},"maxH":${maxH}}`;
}

// v4 presentation ingress reads the foreground row's native facts; the
// legacy ObservedPresentation carrier supplies only ordering/chord/frame
// context, never classification.

function encodeV4ScreenRow(s: {
    out: string;
    full: { x: number; y: number; w: number; h: number } | null;
    work: { x: number; y: number; w: number; h: number } | null;
    complete: boolean;
    manufacturer: string | null;
    model: string | null;
    serial: string | null;
}): string | null {
    if (!isOpaqueId(s.out)) {
        return null;
    }
    const full = encodeV4Rect(s.full);
    const work = encodeV4Rect(s.work);
    if (full === null || work === null) {
        return null;
    }
    // KWin reports in logical pixels, so scale is exactly 1 (never a
    // physical/logical device-pixel ratio). Identity carries the neutral
    // LogicalOutput manufacturer/model/serialNumber facts the observation
    // normalized (null when unknown/unreadable/overbound, never ""); the
    // encoder fails closed on any malformed/overbound/empty text rather
    // than emitting it. Connector has no scripting-surface proof (the DRM
    // connector name is not scripting-wide connector proof, and uuid() is
    // not scripting-exposed), so it always rides null; output names or
    // ordinals are never substituted. Primary is always omitted: the
    // contract primary is the native host-designated output, and the
    // active screen is not that proof.
    const identityText = (value: string | null): string | null => {
        if (value === null) {
            return "null";
        }
        if (typeof value !== "string" || value === "" || utf8ByteLength(value) > 256) {
            return null;
        }
        return encodeV4String(value);
    };
    const manufacturer = identityText(s.manufacturer);
    const model = identityText(s.model);
    const serial = identityText(s.serial);
    if (manufacturer === null || model === null || serial === null) {
        return null;
    }
    return `{"out":${encodeV4String(s.out)},"full":${full},"work":${work},` +
        `"complete":${encodeV4Bool(s.complete)},"scale":1,` +
        `"identity":{"manufacturer":${manufacturer},"model":${model},"serial":${serial},"connector":null}}`;
}

function encodeV4NativeRow(n: {
    out: string; order: string[]; current: string;
    occupancy: Array<{ native: string; count: number | null }>;
}): string | null {
    if (!isOpaqueId(n.out)) {
        return null;
    }
    const seen = new Set<string>();
    const order: string[] = [];
    for (const id of n.order) {
        if (!isOpaqueId(id) || seen.has(id)) {
            return null;
        }
        seen.add(id);
        order.push(encodeV4String(id));
    }
    const occupancy: string[] = [];
    for (const o of n.occupancy) {
        if (!isOpaqueId(o.native)) {
            return null;
        }
        const count = o.count === null ? "null" : encodeV4Int(o.count);
        if (count === null) {
            return null;
        }
        occupancy.push(`{"native":${encodeV4String(o.native)},"count":${count}}`);
    }
    // Empty current is the read gap: `currentKnown:false` with null current
    // preserves it truthfully instead of holding, while any readable current
    // is known. Native order/current stay Desktop-only; this capability-false
    // host never reports a detached current.
    const current = n.current === "" ? "null" : encodeV4NullableId(n.current);
    if (current === null) {
        return null;
    }
    const currentKnown = encodeV4Bool(n.current !== "");
    return `{"out":${encodeV4String(n.out)},"order":[${order.join(",")}],` +
        `"current":${current},"occupancy":[${occupancy.join(",")}],` +
        `"currentKnown":${currentKnown},"detachedCurrent":null}`;
}

// Adapter-local FrameWitness producer: the captured LOCAL invalidation
// watermark (observation.localInvalidWatermark, retained by the entry's
// start/end fence around the actual capture), never the native effect
// counter/sourceSeq/broker obs. Fail-closed null on any reentrant
// invalidation (null watermark), changed generation/foreground/lifetime/
// inventory/readability, unknown/malformed effect coverage, or unknown
// frame. Unknown/mismatch suppresses only witness/paint; the report stays
// alive. Known foreground must join the exact same-capture in-scope live
// window lifetime with its correct fresh frame; mismatched
// presentation.foreground vs focusedGlobal (or a different foregroundRow)
// never mints.
export function deriveLocalFrameWitness(
    observation: WorldObservation,
): { win: string; obs: string; frame: [number, number, number, number]; foreground: string } | null {
    const watermark = observation.localInvalidWatermark ?? null;
    if (typeof watermark !== "string" || !isCanonicalU64(watermark)) {
        return null;
    }
    if (incrementU64(watermark) === null) {
        // Exhausted local watermark: invalidate() holds at u64 max instead
        // of wrapping, so a straddling invalidation at the cap is
        // undetectable by start/end comparison. Fail closed.
        return null;
    }
    if (observation.complete !== true) {
        return null;
    }
    const cover = observation.nativeInvalidWitness ?? null;
    if (
        cover === null || typeof cover !== "object" || Array.isArray(cover) ||
        typeof cover.instance !== "string" || !isOpaqueId(cover.instance) ||
        typeof cover.counter !== "string" || !isCanonicalU64(cover.counter)
    ) {
        return null;
    }
    const foreground = observation.presentation.foreground;
    const focused = observation.focusedGlobal;
    if (typeof foreground !== "string" || foreground === "" || !isOpaqueId(foreground)) {
        return null;
    }
    if (foreground !== focused) {
        return null;
    }
    const row = observation.windowFacts.find((w) => w.win === focused) ?? null;
    if (row === null || row.win !== foreground) {
        return null;
    }
    if (observation.closed.includes(foreground)) {
        return null;
    }
    if (row.minimized) {
        return null;
    }
    if (encodeV4Rect(row.rectV4) === null) {
        return null;
    }
    const live = observation.presentation.frame;
    if (
        live === null || live.x !== row.rectV4.x || live.y !== row.rectV4.y ||
        live.w !== row.rectV4.w || live.h !== row.rectV4.h
    ) {
        return null;
    }
    return {
        win: foreground, obs: watermark,
        frame: [row.rectV4.x, row.rectV4.y, row.rectV4.w, row.rectV4.h],
        foreground,
    };
}

function encodeV4Presentation(
    observation: WorldObservation,
    foregroundRow: RawWindowFact | null,
): string | null {
    const presentation = observation.presentation;
    const esc = encodeV4String;
    const foreground = encodeV4EmptyOrId(presentation.foreground);
    const moveWindow = encodeV4EmptyOrId(presentation.moveWindow);
    if (foreground === null || moveWindow === null) {
        return null;
    }
    // With no observed foreground every foreground-relative fact is
    // unknown (null), matching the empty-report witness; chord/ordering
    // facts ride as observed.
    const minimized = foregroundRow === null ? "null" : encodeV4Bool(foregroundRow.minimized);
    const maximized = foregroundRow === null ? "null" : encodeV4Bool(foregroundRow.maximizeMode !== 0);
    const fullscreen = foregroundRow === null ? "null" : encodeV4Bool(foregroundRow.fullScreen);
    const hostHidden = foregroundRow === null ? "null" : encodeV4Bool(foregroundRow.hidden);
    const hiddenWorkspace = foregroundRow === null
        ? "null"
        : encodeV4Bool(presentation.hiddenWorkspace);
    const frame = foregroundRow === null || foregroundRow.minimized
        ? "null"
        : encodeV4Rect(foregroundRow.rectV4);
    if (frame === null) {
        return null;
    }
    const pagerOrder: string[] = [];
    for (const id of presentation.pagerOrder) {
        if (!isOpaqueId(id)) {
            return null;
        }
        pagerOrder.push(esc(id));
    }
    const pagerFrames: string[] = [];
    for (const f of presentation.pagerFrames) {
        if (!isOpaqueId(f.win)) {
            return null;
        }
        const live = encodeV4Rect(f.live);
        if (live === null) {
            return null;
        }
        pagerFrames.push(`{"win":${esc(f.win)},"live":${live}}`);
    }
    // Adapter-local causal witness: exact same-capture {win,obs,frame,
    // foreground} join, or null when unproven. Unknown/mismatch suppresses
    // only witness/paint; tiling/report stay alive. Core eligibility owns
    // every hide verdict; this never adds one.
    const witness = deriveLocalFrameWitness(observation);
    const witnessJson = witness === null
        ? "null"
        : `{"win":${esc(witness.win)},"obs":"${witness.obs}",` +
          `"frame":[${witness.frame[0]},${witness.frame[1]},${witness.frame[2]},${witness.frame[3]}],` +
          `"foreground":${esc(witness.foreground)}}`;
    const foregroundOut = foregroundRow === null
        ? "null"
        : encodeV4NullableId(foregroundRow.out);
    if (foregroundOut === null) {
        return null;
    }
    return `{"foreground":${foreground},"minimized":${minimized},` +
        `"maximized":${maximized},"fullscreen":${fullscreen},` +
        `"hostHidden":${hostHidden},"hiddenWorkspace":${hiddenWorkspace},` +
        `"frame":${frame},"chordHeld":${encodeV4Bool(presentation.chordHeld)},` +
        `"moveWindow":${moveWindow},"pagerOrder":[${pagerOrder.join(",")}],` +
        `"pagerFrames":[${pagerFrames.join(",")}],"witness":${witnessJson},` +
        `"foregroundOut":${foregroundOut}}`;
}

export interface WorldReportV4IntentRecord {
    readonly win: string;
    readonly data: string;
}

// Minimal producer input for the v4 inner report. Attempt lanes ride the
// retained mechanical evidence the apply loop keeps (latest-wins per
// window/operation/phase, one row per window state property); the producer
// emits only what it measured. rendererInput is never minted. focusFeedback
// rides the retained one-shot focus correlation below (empty when nothing
// was spent).
export interface WorldReportV4Input {
    readonly observation: WorldObservation;
    readonly focusChanges: FocusChanges | null;
    readonly creationAttempts: ReadonlyArray<WorldCreationAttempt>;
    readonly frameAttempts: ReadonlyArray<WorldFrameAttempt>;
    readonly memberAttempts: ReadonlyArray<WorldMemberAttempt>;
    readonly viewAttempts: ReadonlyArray<WorldViewAttempt>;
    // Retained native-state evidence (empty when nothing was spent; the
    // wire lane is required so empty rides the literal empty array, never
    // an omission).
    readonly stateAttempts: ReadonlyArray<WorldStateAttempt>;
    // Retained one-shot focus correlation (empty when nothing spent;
    // omitted lanes backfill the same empty default).
    readonly focusFeedbacks?: ReadonlyArray<WorldFocusFeedback>;
    readonly rosterFeedback?: WorldRosterFeedback;
    readonly intentRecords: ReadonlyArray<WorldReportV4IntentRecord>;
}

export interface WorldAttemptLanes {
    frames: WorldFrameAttempt[];
    members: WorldMemberAttempt[];
    views: WorldViewAttempt[];
    states: WorldStateAttempt[];
    focus: WorldFocusFeedback[];
}

export interface IncorporatedReportRows {
    closed: ReadonlySet<string>;
    attempts: ReadonlySet<string>;
}

export function incorporatedReportRows(closed: ReadonlyArray<string>, delivered: WorldAttemptLanes): IncorporatedReportRows {
    const attempts = new Set<string>();
    const collect = <T>(rows: T[], encode: (row: T) => string | null): void => {
        for (const row of rows) {
            const bytes = encode(row);
            if (bytes !== null) attempts.add(bytes);
        }
    };
    collect(delivered.frames, encodeV4FrameAttempt);
    collect(delivered.members, encodeV4MemberAttempt);
    collect(delivered.views, encodeV4ViewAttempt);
    collect(delivered.states, encodeV4StateAttempt);
    collect(delivered.focus, encodeV4FocusFeedback);
    return { closed: new Set(closed.map(encodeV4String)), attempts };
}

export function subtractIncorporatedAttempts(delivered: WorldAttemptLanes, incorporated: IncorporatedReportRows): WorldAttemptLanes {
    if (incorporated.attempts.size === 0) return delivered;
    const retain = <T>(rows: T[], encode: (row: T) => string | null): T[] => rows.filter((row) => {
        const bytes = encode(row);
        return bytes === null || !incorporated.attempts.has(bytes);
    });
    return {
        frames: retain(delivered.frames, encodeV4FrameAttempt),
        members: retain(delivered.members, encodeV4MemberAttempt),
        views: retain(delivered.views, encodeV4ViewAttempt),
        states: retain(delivered.states, encodeV4StateAttempt),
        focus: retain(delivered.focus, encodeV4FocusFeedback),
    };
}

export interface FrozenWorldReport {
    encode(changes: FocusChanges | null): string | null;
    subtract(incorporated: IncorporatedReportRows): void;
}

export function buildWorldReportV4InnerJson(input: WorldReportV4Input): string | null {
    return freezeWorldReportV4InnerJson(input)?.encode(input.focusChanges) ?? null;
}

// Encode all native facts now, but bind the interval to the incorporated
// predecessor when this cut reaches the wire. The closure holds only bytes.
export function freezeWorldReportV4InnerJson(input: Omit<WorldReportV4Input, "focusChanges">): FrozenWorldReport | null {
    const { observation } = input;
    const esc = encodeV4String;
    const screens: string[] = [];
    for (const s of observation.screens) {
        const row = encodeV4ScreenRow(s);
        if (row === null) {
            return null;
        }
        screens.push(row);
    }
    const windows: string[] = [];
    const seenWindows = new Set<string>();
    const shown = typeof observation.localInvalidWatermark === "string" ? observation.shownWindows : undefined;
    for (const w of observation.windowFacts) {
        const row = encodeV4WindowRow(w, observation.hostOwned, shown?.has(w.win) === true);
        if (row === null) {
            return null;
        }
        if (seenWindows.has(w.win)) {
            return null;
        }
        seenWindows.add(w.win);
        windows.push(row);
    }
    let closed: string[] = [];
    for (const id of observation.closed) {
        if (!isOpaqueId(id) || seenWindows.has(id)) {
            return null;
        }
        closed.push(esc(id));
    }
    const native: string[] = [];
    const seenNative = new Set<string>();
    for (const n of observation.native) {
        const row = encodeV4NativeRow(n);
        if (row === null || seenNative.has(n.out)) {
            return null;
        }
        seenNative.add(n.out);
        native.push(row);
    }
    const focused = encodeV4EmptyOrId(observation.focusedGlobal);
    const cursor = observation.cursor === null
        ? "null"
        : (() => {
            const x = encodeV4Int(observation.cursor.x);
            const y = encodeV4Int(observation.cursor.y);
            return x === null || y === null ? null : `[${x},${y}]`;
        })();
    if (focused === null || cursor === null) {
        return null;
    }
    const actionForeground = encodeV4NullableId(observation.actionForeground);
    const actionCached = encodeV4NullableId(observation.actionCached);
    if (actionForeground === null || actionCached === null) {
        return null;
    }
    const actionOutputs: string[] = [];
    for (const out of observation.actionOutputs) {
        if (!isOpaqueId(out)) {
            return null;
        }
        actionOutputs.push(esc(out));
    }
    const foregroundRow = observation.focusedGlobal === ""
        ? null
        : (observation.windowFacts.find((w) => w.win === observation.focusedGlobal) ?? null);
    const presentation = encodeV4Presentation(observation, foregroundRow);
    if (presentation === null) {
        return null;
    }
    const intentRecords: string[] = [];
    for (const record of input.intentRecords) {
        if (!isOpaqueId(record.win) || typeof record.data !== "string") {
            return null;
        }
        intentRecords.push(`{"win":${esc(record.win)},"data":${esc(record.data)}}`);
    }
    // Attempt lanes ride only when populated; omission backfills the
    // observation-only default. The producer omits every lane it did not
    // measure rather than emitting empty reassurance.
    let lanes = "";
    const attemptLane = (
        key: string,
        rows: ReadonlyArray<unknown>,
        encode: (row: never) => string | null,
    ): boolean => {
        if (rows.length === 0) {
            return true;
        }
        const encoded: string[] = [];
        for (const row of rows) {
            const bytes = encode(row as never);
            if (bytes === null) {
                return false;
            }
            encoded.push(bytes);
        }
        lanes += `,"${key}":[${encoded.join(",")}]`;
        return true;
    };
    const attemptOk =
        attemptLane("creationAttempts", input.creationAttempts, encodeV4CreationAttempt);
    if (!attemptOk) {
        return null;
    }
    // Capture-only raw lanes for the broker to validate and strip before
    // the strict decode. The script never mints gesture ingress: the
    // gesture lane always rides null and the broker folds the raw native
    // snapshot plus the same-capture windowAt fact into core ingress.
    // The normative cursorHit gate lives with the lane below.
    const nativeGesture = (observation.nativeGesture ?? null) === null
        ? "null"
        : rawNativeGestureJson(observation.nativeGesture as NativeGestureSnapshot);
    const cursorWindow = (observation.cursorWindow ?? null) === null
        ? "null"
        : encodeV4NullableId(observation.cursorWindow as string);
    if (cursorWindow === null) {
        return null;
    }
    // Omit the normative lane unless the raw hit resolves to the SAME
    // report's final emitted windows: scope-foreign, unreported
    // (panel/popup), and unreadable/held hits stay omitted, and a
    // missing cursor never emits a hit. The raw lane above still rides
    // verbatim for the broker to validate and strip.
    const rawHit = observation.cursorWindow ?? null;
    const cursorHitLane = observation.cursor === null ||
        typeof rawHit !== "string" ||
        !seenWindows.has(rawHit)
        ? ""
        : `,"cursorHit":${cursorWindow}`;
    const witness = (observation.nativeInvalidWitness ?? null) === null
        ? "null"
        : `{"instance":${esc((observation.nativeInvalidWitness as { instance: string }).instance)},` +
          `"counter":${esc((observation.nativeInvalidWitness as { counter: string }).counter)}}`;
    // Retained one-shot focus correlation rides verbatim in canonical key
    // order (at most one entry per spent effect id). Empty rides the
    // literal empty lane, never an omission: the core requires the key.
    let focusRows: string[] = [];
    for (const row of input.focusFeedbacks ?? []) {
        const bytes = encodeV4FocusFeedback(row);
        if (bytes === null) {
            return null;
        }
        focusRows.push(bytes);
    }
    const rosterFeedback = input.rosterFeedback === undefined ? undefined : encodeV4RosterFeedback(input.rosterFeedback);
    if (rosterFeedback === null) return null;
    const rosterLane = rosterFeedback === undefined ? "" : `,"rosterFeedback":${rosterFeedback}`;
    // Retained property-attempt evidence rides verbatim in canonical key
    // order inside one required propertyAttempts array. Empty rides the
    // literal empty lane, never an omission. A row that cannot be spelled
    // canonically fails the whole report closed, never a partial lane.
    let propertyRows: string[] = [];
    const pushPropertyRows = <T>(
        rows: ReadonlyArray<T>,
        encode: (row: T) => string | null,
    ): boolean => {
        for (const row of rows) {
            const bytes = encode(row);
            if (bytes === null) {
                return false;
            }
            propertyRows.push(bytes);
        }
        return true;
    };
    if (
        !pushPropertyRows(input.frameAttempts, encodeV4FrameAttempt) ||
        !pushPropertyRows(input.memberAttempts, encodeV4MemberAttempt) ||
        !pushPropertyRows(input.viewAttempts, encodeV4ViewAttempt) ||
        !pushPropertyRows(input.stateAttempts, encodeV4StateAttempt)
    ) {
        return null;
    }
    // Required foreground provenance bit: true with nonempty focused proves
    // bound foreground, true with empty proves no client, false (always with
    // empty focus) means unknown. False with nonempty focus is invalid and
    // fails the whole report closed, never a guessed bit.
    const foregroundKnown = observation.foregroundKnown === true;
    if (!foregroundKnown && observation.focusedGlobal !== "") {
        return null;
    }
    const prefix = `{"screens":[${screens.join(",")}],"windows":[${windows.join(",")}],"closed":[`;
    const beforeFocus = `],"native":[${native.join(",")}],` +
        `"focused":${focused},"foregroundKnown":${encodeV4Bool(foregroundKnown)},"focusChanges":`;
    const suffix = `,"complete":${encodeV4Bool(observation.complete)},` +
        `"gesture":${encodeV4Bool(observation.gesture)},"cursor":${cursor},` +
        `"pointerActivity":null,"warpSpent":null,` +
        `"actionForeground":${actionForeground},"actionCached":${actionCached},` +
        `"actionOutputs":[${actionOutputs.join(",")}],` +
        `"presentation":${presentation}${lanes},` +
        `"intentRecords":[${intentRecords.join(",")}],` +
        `"propertyAttempts":[`;
    const end = `],"rendererInput":null${rosterLane},` +
        `"nativeGesture":${nativeGesture},"cursorWindow":${cursorWindow}${cursorHitLane},` +
        `"nativeInvalidWitness":${witness}}`;
    return {
        encode: (changes) => encodeV4ReportFocusChanges(changes,
            prefix + closed.join(",") + beforeFocus,
            suffix + propertyRows.join(",") + `],"focusFeedback":[${focusRows.join(",")}` + end),
        subtract: (incorporated) => {
            if (incorporated.closed.size > 0) closed = closed.filter((row) => !incorporated.closed.has(row));
            if (incorporated.attempts.size > 0) {
                propertyRows = propertyRows.filter((row) => !incorporated.attempts.has(row));
                focusRows = focusRows.filter((row) => !incorporated.attempts.has(row));
            }
        },
    };
}

function encodeV4ReportFocusChanges(changes: FocusChanges | null, prefix: string, suffix: string): string | null {
    const esc = encodeV4String;
    if (changes === undefined) {
        return null;
    }
    let focusChanges = "null";
    if (changes !== null) {
        if (changes.after !== null && !isCanonicalU64(changes.after)) {
            return null;
        }
        let events = "null";
        if (changes.events !== null) {
            if (changes.events.length > MAX_FOCUS_CHANGES) {
                return null;
            }
            const rows: string[] = [];
            for (const event of changes.events) {
                if (event.kind === "foreground" &&
                    (event.win === null || event.win === "" || isOpaqueId(event.win))) {
                    rows.push(`{"kind":"foreground","win":${event.win === null ? "null" : esc(event.win)}}`);
                } else if (event.kind === "view" && isOpaqueId(event.out) && isOpaqueId(event.native)) {
                    // The local tracker records the native selector string;
                    // the wire spelling is the exact tagged ViewRef object.
                    rows.push(`{"kind":"view","out":${esc(event.out)},"native":` +
                        `{"kind":"native","out":${esc(event.out)},"ws":${esc(event.native)}}}`);
                } else {
                    return null;
                }
            }
            events = `[${rows.join(",")}]`;
        }
        focusChanges = `{"after":${changes.after === null ? "null" : esc(changes.after)},"events":${events}}`;
    }
    return prefix + focusChanges + suffix;
}

const FRAME_SETTERS = new Set(["accepted", "refused", "threw"]);
const FOCUS_CALLED_REASONS = new Set([
    "", "identity-stale", "scope-held", "unreadable", "unsupported",
    "preimage-unavailable", "foreground-changed", "fullscreen", "game",
    "show-blocked", "focus-unproven", "superseded", "native-refused",
]);
const FOCUS_NO_CALL_REASONS = new Set([
    "focus-no-reason", "focus-identity-stale", "focus-scope-held",
    "focus-unreadable", "focus-unsupported", "focus-preimage-unavailable",
    "focus-foreground-changed", "focus-fullscreen", "focus-game",
    "focus-show-blocked", "focus-foreground-unproven", "focus-superseded",
    "focus-native-refused",
]);

function encodeV4CalledDisposition(d: unknown): string | null {
    if (typeof d !== "object" || d === null || Array.isArray(d)) {
        return null;
    }
    const o = d as Record<string, unknown>;
    if (!hasExactKeys(o, ["kind", "setter"]) || o["kind"] !== "called") {
        return null;
    }
    const setter = o["setter"];
    if (typeof setter !== "string" || !FRAME_SETTERS.has(setter)) {
        return null;
    }
    return `{"kind":"called","setter":${encodeV4String(setter)}}`;
}

function encodeV4MemberDisposition(d: unknown): string | null {
    if (typeof d !== "object" || d === null || Array.isArray(d)) {
        return null;
    }
    const o = d as Record<string, unknown>;
    if (o["kind"] === "called") {
        return encodeV4CalledDisposition(o);
    }
    if (o["kind"] === "already-at-target" && hasExactKeys(o, ["kind"])) {
        return `{"kind":"already-at-target"}`;
    }
    if (o["kind"] === "refused-before-call" && hasExactKeys(o, ["kind"])) {
        return `{"kind":"refused-before-call"}`;
    }
    return null;
}

function encodeV4FramePurpose(p: unknown): string | null {
    if (typeof p !== "object" || p === null || Array.isArray(p)) {
        return null;
    }
    const o = p as Record<string, unknown>;
    if (o["kind"] === "layout" && hasExactKeys(o, ["kind"])) {
        return `{"kind":"layout"}`;
    }
    if (o["kind"] === "float-placement" && hasExactKeys(o, ["kind", "op", "pre"])) {
        const op = o["op"];
        if (typeof op !== "string" || !isOpaqueId(op)) {
            return null;
        }
        const pre = encodeV4RectTuple(o["pre"] as [number, number, number, number] | null);
        if (pre === null) {
            return null;
        }
        return `{"kind":"float-placement","op":${encodeV4String(op)},"pre":${pre}}`;
    }
    return null;
}

// Canonical v4 visibility-sample writer: the broker-owned observation
// watermark plus nullable lifetime/visibility/minimized/hostHidden facts
// in canonical key order. Any malformed shape fails the row closed.
function encodeV4VisibilitySample(s: WorldVisibilitySample): string | null {
    if (typeof s !== "object" || s === null || Array.isArray(s)) {
        return null;
    }
    if (typeof s.obs !== "string" || !isCanonicalU64(s.obs)) {
        return null;
    }
    const optBool = (v: unknown): string | null => {
        if (v === null) {
            return "null";
        }
        return typeof v === "boolean" ? encodeV4NullableBool(v) : null;
    };
    const lifetimeMatched = optBool(s.lifetimeMatched);
    const visible = optBool(s.visible);
    const suppressionOwned = optBool(s.suppressionOwned);
    const minimized = optBool(s.minimized);
    const hostHidden = optBool(s.hostHidden);
    if (lifetimeMatched === null || visible === null || suppressionOwned === null || minimized === null || hostHidden === null) {
        return null;
    }
    return `{"obs":${encodeV4String(s.obs)},"lifetimeMatched":${lifetimeMatched},` +
        `"visibility":{"visible":${visible},"suppressionOwned":${suppressionOwned}},` +
        `"minimized":${minimized},"hostHidden":${hostHidden}}`;
}

// Canonical v4 arrival-bracket writer (native arm only: KDE is host-owned;
// a logical arm has no wire spelling here and fails closed). The home
// rides the native workspace namespace, or null when unreadable; the
// frame rides the live rect tuple, or null when unreadable.
function encodeV4ArrivalBracket(b: WorldArrivalBracket): string | null {
    if (typeof b !== "object" || b === null || Array.isArray(b)) {
        return null;
    }
    if (!isOpaqueId(b.win) || typeof b.obs !== "string" || !isCanonicalU64(b.obs)) {
        return null;
    }
    const before = encodeV4VisibilitySample(b.before);
    const after = encodeV4VisibilitySample(b.after);
    if (before === null || after === null) {
        return null;
    }
    let home: string | null = null;
    if (b.home === null) {
        home = "null";
    } else if (typeof b.home === "object" && isOpaqueId(b.home.out) && isOpaqueId(b.home.ws)) {
        home = `{"kind":"native","out":${encodeV4String(b.home.out)},"ws":${encodeV4String(b.home.ws)}}`;
    } else {
        return null;
    }
    const frame = encodeV4RectTuple(b.frame);
    if (home === null || frame === null) {
        return null;
    }
    return `{"win":${encodeV4String(b.win)},"obs":${encodeV4String(b.obs)},` +
        `"before":${before},"kind":"native","home":${home},` +
        `"frame":${frame},"after":${after}}`;
}

// Canonical v4 focus-feedback writer: the exact required keys in
// canonical order. Any malformed shape fails the whole report closed.
export function encodeV4FocusFeedback(f: WorldFocusFeedback): string | null {
    if (typeof f !== "object" || f === null || Array.isArray(f)) {
        return null;
    }
    const o = f as Record<string, unknown>;
    if (!isOpaqueId(f.id) || !isOpaqueId(f.target)) {
        return null;
    }
    if (typeof f.rev !== "string" || !isCanonicalU64(f.rev)) {
        return null;
    }
    if (typeof f.disposition !== "object" || f.disposition === null || Array.isArray(f.disposition)) {
        return null;
    }
    const dispObj = f.disposition as Record<string, unknown>;
    let dispFragment: string;
    if (dispObj["kind"] === "called") {
        if (!hasExactKeys(o, [
            "id", "target", "rev", "disposition", "reason",
            "pre", "post", "foregroundProven", "arrival", "attemptMs",
        ])) {
            return null;
        }
        const disp = encodeV4CalledDisposition(dispObj);
        const reason = o["reason"];
        if (disp === null || typeof reason !== "string" || !FOCUS_CALLED_REASONS.has(reason)) {
            return null;
        }
        dispFragment = `"disposition":${disp},"reason":${encodeV4String(reason)}`;
    } else if (dispObj["kind"] === "not-called") {
        if (!hasExactKeys(o, [
            "id", "target", "rev", "disposition",
            "pre", "post", "foregroundProven", "arrival", "attemptMs",
        ])) {
            return null;
        }
        if (!hasExactKeys(dispObj, ["kind", "reason"])) {
            return null;
        }
        const reason = dispObj["reason"];
        if (typeof reason !== "string" || !FOCUS_NO_CALL_REASONS.has(reason)) {
            return null;
        }
        dispFragment = `"disposition":{"kind":"not-called","reason":${encodeV4String(reason)}}`;
    } else {
        return null;
    }
    const pre = encodeV4NullableId(f.pre);
    const post = encodeV4NullableId(f.post);
    if (pre === null || post === null || typeof f.foregroundProven !== "boolean") {
        return null;
    }
    if (!Array.isArray(f.arrival)) {
        return null;
    }
    const brackets: string[] = [];
    for (const b of f.arrival) {
        const bytes = encodeV4ArrivalBracket(b as WorldArrivalBracket);
        if (bytes === null) {
            return null;
        }
        brackets.push(bytes);
    }
    if (typeof f.attemptMs !== "string" || !isCanonicalU64(f.attemptMs)) {
        return null;
    }
    return `{"id":${encodeV4String(f.id)},"target":${encodeV4String(f.target)},` +
        `"rev":${encodeV4String(f.rev)},${dispFragment},"pre":${pre},"post":${post},` +
        `"foregroundProven":${encodeV4Bool(f.foregroundProven)},` +
        `"arrival":[${brackets.join(",")}],"attemptMs":${encodeV4String(f.attemptMs)}}`;
}

// Retained mechanical attempt lanes ride verbatim in canonical key order.
// Member/view rows carry approved v4 WorkspaceRefs; a row that cannot be
// spelled canonically fails the whole report closed.
export function encodeV4FrameAttempt(a: WorldFrameAttempt): string | null {
    if (typeof a !== "object" || a === null || Array.isArray(a)) {
        return null;
    }
    if (!hasExactKeys(a as unknown as Record<string, unknown>, [
        "win", "target", "disposition", "readback", "dpiBefore", "dpiAfter", "attemptId", "attemptMs", "purpose",
    ])) {
        return null;
    }
    if (!isOpaqueId(a.win)) {
        return null;
    }
    const target = encodeV4RectTuple(a.target);
    const disposition = encodeV4CalledDisposition(a.disposition);
    const readback = encodeV4RectTuple(a.readback);
    const purpose = encodeV4FramePurpose(a.purpose);
    if (target === null || disposition === null || readback === null || purpose === null) {
        return null;
    }
    const dpiBefore = a.dpiBefore === null ? "null" : encodeV4Int(a.dpiBefore);
    const dpiAfter = a.dpiAfter === null ? "null" : encodeV4Int(a.dpiAfter);
    if (dpiBefore === null || dpiAfter === null) {
        return null;
    }
    if (typeof a.attemptId !== "string" || !isCanonicalU64(a.attemptId)) {
        return null;
    }
    const attemptMs = a.attemptMs === null
        ? "null"
        : (typeof a.attemptMs === "string" && isCanonicalU64(a.attemptMs))
            ? encodeV4String(a.attemptMs)
            : null;
    if (attemptMs === null) {
        return null;
    }
    return `{"kind":"frame","win":${encodeV4String(a.win)},"target":${target},` +
        `"disposition":${disposition},"readback":${readback},` +
        `"dpiBefore":${dpiBefore},"dpiAfter":${dpiAfter},` +
        `"attemptId":${encodeV4String(a.attemptId)},"attemptMs":${attemptMs},"purpose":${purpose}}`;
}

// Canonical v4 member/view evidence writer: one WorkspaceRef object per
// non-null ref in canonical key order (`kind`, `out`, `ws`), or null
// for unreadable. Member refs carry either approved namespace;
// view refs are native-only (a logical view ref has no wire spelling
// and fails closed). Malformed ids fail the whole row closed.
function encodeV4WorkspaceRef(value: WorldMemberRef, nativeOnly: boolean): string | null {
    if (typeof value !== "object" || value === null || Array.isArray(value)) {
        return null;
    }
    const kind = (value as { kind: unknown }).kind;
    if (kind !== "logical" && kind !== "native") {
        return null;
    }
    if (kind === "logical" && nativeOnly) {
        return null;
    }
    const out = (value as { out: unknown }).out;
    const ws = (value as { ws: unknown }).ws;
    if (!isOpaqueId(out) || !isOpaqueId(ws)) {
        return null;
    }
    return `{"kind":${encodeV4String(kind)},"out":${encodeV4String(out)},"ws":${encodeV4String(ws)}}`;
}

export function encodeV4MemberAttempt(a: WorldMemberAttempt): string | null {
    if (typeof a !== "object" || a === null || Array.isArray(a)) {
        return null;
    }
    if (!hasExactKeys(a as unknown as Record<string, unknown>, [
        "op", "win", "out", "ws", "disposition", "pre", "post", "attemptMs",
    ])) {
        return null;
    }
    if (!isOpaqueId(a.op) || !isOpaqueId(a.win) || !isOpaqueId(a.out) || !isOpaqueId(a.ws)) {
        return null;
    }
    const disposition = encodeV4MemberDisposition(a.disposition);
    const pre = a.pre === null ? "null" : encodeV4WorkspaceRef(a.pre, false);
    const post = a.post === null ? "null" : encodeV4WorkspaceRef(a.post, false);
    if (disposition === null || pre === null || post === null) {
        return null;
    }
    if (typeof a.attemptMs !== "string" || !isCanonicalU64(a.attemptMs)) {
        return null;
    }
    return `{"kind":"member","op":${encodeV4String(a.op)},"win":${encodeV4String(a.win)},` +
        `"out":${encodeV4String(a.out)},"ws":${encodeV4String(a.ws)},` +
        `"disposition":${disposition},"pre":${pre},"post":${post},` +
        `"attemptMs":${encodeV4String(a.attemptMs)}}`;
}

export function encodeV4ViewAttempt(a: WorldViewAttempt): string | null {
    if (typeof a !== "object" || a === null || Array.isArray(a)) {
        return null;
    }
    if (!hasExactKeys(a as unknown as Record<string, unknown>, [
        "op", "out", "ws", "disposition", "pre", "post", "base", "attemptMs",
    ])) {
        return null;
    }
    if (!isOpaqueId(a.op) || !isOpaqueId(a.out) || !isOpaqueId(a.ws)) {
        return null;
    }
    const disposition = encodeV4CalledDisposition(a.disposition);
    const ref = (v: WorldViewRef | null): string | null =>
        (v === null ? "null" : encodeV4WorkspaceRef(v, true));
    const pre = ref(a.pre);
    const post = ref(a.post);
    const base = ref(a.base);
    if (disposition === null || pre === null || post === null || base === null) {
        return null;
    }
    if (typeof a.attemptMs !== "string" || !isCanonicalU64(a.attemptMs)) {
        return null;
    }
    return `{"kind":"view","op":${encodeV4String(a.op)},"out":${encodeV4String(a.out)},` +
        `"ws":${encodeV4String(a.ws)},"disposition":${disposition},` +
        `"pre":${pre},"post":${post},"base":${base},` +
        `"attemptMs":${encodeV4String(a.attemptMs)},"postMember":null}`;
}

// Canonical v4 native-state attempt writer: the exact required keys in
// canonical order. Any malformed shape fails the whole report closed:
// bad window id, unknown property, non-boolean target, bad rev,
// unknown disposition, non-boolean-or-null pre/post, or a non-canonical
// stamp. `target` is never nullable; `pre`/`post` ride null only when
// unreadable.
export function encodeV4StateAttempt(a: WorldStateAttempt): string | null {
    if (typeof a !== "object" || a === null || Array.isArray(a)) {
        return null;
    }
    if (!hasExactKeys(a as unknown as Record<string, unknown>, [
        "win", "property", "target", "rev", "disposition", "pre", "post", "attemptMs",
    ])) {
        return null;
    }
    if (!isOpaqueId(a.win)) {
        return null;
    }
    if (typeof a.property !== "string" || !STATE_PROPERTIES.has(a.property)) {
        return null;
    }
    if (typeof a.target !== "boolean") {
        return null;
    }
    if (typeof a.rev !== "string" || !isCanonicalU64(a.rev)) {
        return null;
    }
    const disposition = encodeV4CalledDisposition(a.disposition);
    if (disposition === null) {
        return null;
    }
    const flag = (v: unknown): string | null =>
        (v === null ? "null" : (typeof v === "boolean" ? encodeV4Bool(v) : null));
    const pre = flag(a.pre);
    const post = flag(a.post);
    if (pre === null || post === null) {
        return null;
    }
    if (typeof a.attemptMs !== "string" || !isCanonicalU64(a.attemptMs)) {
        return null;
    }
    return `{"kind":"state","win":${encodeV4String(a.win)},"property":${encodeV4String(a.property)},` +
        `"target":${encodeV4Bool(a.target)},"rev":${encodeV4String(a.rev)},` +
        `"disposition":${disposition},"pre":${pre},"post":${post},` +
        `"attemptMs":${encodeV4String(a.attemptMs)}}`;
}

function encodeV4CreationAttempt(a: WorldCreationAttempt): string | null {
    if (!isOpaqueId(a.op) || !isOpaqueId(a.ws) || !isOpaqueId(a.out)) {
        return null;
    }
    const before: string[] = [];
    for (const id of a.before) {
        if (!isOpaqueId(id)) {
            return null;
        }
        before.push(encodeV4String(id));
    }
    const after: string[] = [];
    for (const id of a.after) {
        if (!isOpaqueId(id)) {
            return null;
        }
        after.push(encodeV4String(id));
    }
    const created = a.created === null ? "null" : encodeV4NullableId(a.created);
    if (created === null) {
        return null;
    }
    return `{"op":${encodeV4String(a.op)},"ws":${encodeV4String(a.ws)},` +
        `"out":${encodeV4String(a.out)},"setter":${encodeV4String(a.setter)},` +
        `"before":[${before.join(",")}],"after":[${after.join(",")}],` +
        `"created":${created},"attemptMs":${encodeV4String(a.attemptMs)}}`;
}
