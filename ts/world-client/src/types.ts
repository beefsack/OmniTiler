// World v4 report/reply protocol types (strict v4, no v1/v2/v3 route).
// Keys mirror tiler-protocol/src/world_protocol.rs exactly; the broker
// owns sequencing, so the inner report carries NO broker-owned keys
// (owner, adapter, gen, obs, reqSeq, req, cmdSeq, command, monotonicMs).
// Host-neutral: no KWin observation, gesture-transport, or D-Bus types.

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

// Additive v4 broker command proof: an optional `rendererInput` lane
// beside `command` on the queue envelope, or trailing on one flat
// inline command entry. Omission is the pre-proof behavior; a present
// proof is exact (`rev` plus `target` only, no null) with opaque ids.
export type WorldRendererInputTarget =
    | { kind: "workspace"; out: string; ws: string }
    | { kind: "window"; out: string; ws: string; win: string }
    | { kind: "group"; out: string; ws: string; group: string };

export interface WorldRendererInput {
    rev: string;
    target: WorldRendererInputTarget;
}

// One flat inline command entry: the plain v4 command object, or the
// same object with a trailing `rendererInput` proof.
export type WorldInlineCommandEntry =
    | WorldCommand
    | (WorldCommand & { rendererInput: WorldRendererInput });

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
// non-null afterShown. The flat `kind` arm is exact: a window arm always
// carries its target id, a clear arm never carries one (a missing window
// id is an error, never a clear).
export type WorldFocusRequest =
    | {
        kind: "window";
        id: string;
        target: string;
        rev: string;
        cause: WorldFocusCause;
        out: string;
        ws: string;
        cmdSeq: string | null;
        afterShown: WorldAfterShown | null;
    }
    | {
        kind: "clear";
        id: string;
        rev: string;
        cause: WorldFocusCause;
        out: string;
        ws: string;
        cmdSeq: string | null;
        afterShown: WorldAfterShown | null;
    };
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
    // Location arm, matching the wire spelling: the legacy native arm
    // (absent kind, or kind "native") rides `home`; the output arm
    // requires kind "output" and rides `out` with home null - an `out`
    // payload without kind "output" refuses. Existing native producers
    // never set either field.
    kind?: "native" | "output";
    out?: string | null;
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
        // Null only for the feedback of a clear request; a window
        // request correlates only with its exact id.
        target: string | null;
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
        target: string | null;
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

// Retained intent desire from the core (v4 `intentDesired` lane): one
// authoritative current target per window lifetime. String means exact
// saved bytes, null means explicit desired slot absence, missing row
// carries no storage authority and never deletes. The adapter never
// interprets `data`.
export interface WorldIntentDesire {
    readonly win: string;
    readonly data: string | null;
}
