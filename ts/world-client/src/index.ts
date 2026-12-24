// Host-neutral World v4 report/reply protocol client (internal package).
// Reusable by the KWin IIFE bundle and the future GNOME unminified ESM
// extension: pure TS wire types, strict reply parsers, command/envelope
// builders, canonical v4 encoders, the neutral report producer, and the
// handshake/settings connection codecs.
// Host observation/capture and transport stay in each host adapter.

export * from "./seq";
export * from "./focus-changes";
export * from "./types";
export {
    DIRECTIONS, DIAGNOSTIC_KINDS, DIAGNOSTIC_ROWS, DRAG_EDGES, FLOAT_OPERATION_OUTCOMES, FOCUS_CAUSES,
    HOLD_OR_EMPTY, MAX_FOCUS_DEPARTING, MAX_FOCUS_MEMBERS, MAX_FOCUS_SELECTED, MAX_FOCUS_VIEWS,
    MAX_INLINE_COMMANDS, MAX_REPLY_DIAGNOSTICS, MAX_REPLY_NATIVE_CREATIONS, MAX_REPLY_OPERATIONS,
    MAX_REPLY_OUTPUTS, MAX_REPLY_SCOPES, MAX_REPLY_SWITCH_EVENTS, MAX_REPLY_TRANSFERS, MAX_REPLY_WINDOWS,
    MAX_REPLY_WORKSPACES, MAX_ROSTER_NATIVE, MAX_ROSTER_STEPS, MAX_STATE_TARGETS_PER_WINDOW,
    OPERATION_NARROW_CAUSES, OPERATION_OUTCOMES, REJECT_KINDS, STATE_PROPERTIES, SWITCH_FOCUS,
    SWITCH_OUTCOMES, hasExactKeys, isI32, isRect, optU64orNull, parseAuthorityPair, parseAuthorityScope,
    reqOpaqueId,
} from "./parse-util";
export * from "./commands";
export * from "./envelope";
export * from "./parse-reply";
export * from "./parse-presentation";
export * from "./roster";
export * from "./encode";
export * from "./encode-attempts";
export * from "./report";
export * from "./connection";
export * from "./intent-store";
