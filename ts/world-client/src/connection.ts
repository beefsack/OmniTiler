// World v4 connection family (handshake, settings, GN5 lock lifecycle), host-neutral:
// the exact connection shapes routed by `type` through
// `tiler_protocol::connection_protocol::route_connection_request` on the
// single discovery method. No report/reply/capture vocabulary lives here;
// the report lane speaks the same v4 contract (WORLD_CONTRACT_VERSION), and
// there is deliberately no dual protocol route: handshake, settings, and
// report each keep a single v4 shape. The host adapter supplies its own
// application identity and capabilities through the small interfaces below
// and owns all transport and host probing; this module never sends.
//
// Key orders below mirror the Rust codecs exactly (handshake_request,
// settings, handshake_reply, settings_reply, error); decoders accept order
// differences but exact duplicates compare decoded content.

import {
    isCanonicalU64,
    isCorrelationId,
    isGenerationId,
    isOpaqueId,
    WORLD_MAX_REPLY_BYTES,
    WORLD_MAX_REQUEST_BYTES,
    utf8ByteLength,
} from "./seq";
import { hasExactKeys } from "./parse-util";

// Connection wire version: v4 only. The report lane shares the same
// WORLD_CONTRACT_VERSION; connection messages always carry 4.
export const WORLD_CONNECTION_VERSION = 4;

// Window-only process identity token for a native PID known to be absent
// or incomparable. Mirrors ABSENT_PROCESS_ID in
// crates/tiler-core/src/connection.rs; keep both spellings identical. It
// is never own identity: core treats it as known-not-own, so the row
// neither excludes nor holds by itself.
export const ABSENT_PROCESS_ID_TOKEN = "pid-absent";

// Closed FactName catalog in contract order. Unavailable facts ride unique
// and in this order; unknown names refuse.
export const FACT_NAME_CATALOG: ReadonlyArray<string> = [
    "privileged",
    "managed",
    "acceptsInput",
    "activationInhibited",
    "toolWindow",
    "owned",
    "transient",
    "modal",
    "resizable",
    "above",
    "below",
    "owner",
    "parent",
    "role",
    "appId",
    "executable",
    "processId",
    "class",
    "title",
    "activationPolicy",
    "layer",
    "shellSurface",
];

// Host-supplied application identity and host capabilities (hard host
// limits, never per-report values): each host adapter supplies its own
// truthful values through these interfaces. The negotiated selector scope
// is immutable until the next handshake; it is not the user's workspace
// mode.
export interface ApplicationIdentity {
    readonly appId: string | null;
    readonly executable: string | null;
    readonly processId: string | null;
}

export interface HostCapabilities {
    readonly hostOwned: boolean;
    readonly equalCount: boolean;
    readonly sharedNativeRoster: boolean;
    readonly birthClear: boolean;
    readonly nativeSelectorScope: "per-output" | "all-outputs" | "primary-only";
    readonly windowSuppression: boolean;
    // Required: true requires hostOwned:false with windowSuppression:true,
    // mirroring the Rust capability invariants.
    readonly stateNeutralSuppression: boolean;
    readonly levelTriggeredVisibility: boolean;
    readonly maximize: boolean;
    readonly fullscreen: boolean;
    readonly nativeSticky: boolean;
    readonly above: boolean;
    readonly warp: boolean;
    readonly tiledFloatTransfer: boolean;
    // Optional on existing host adapters (absent renders false, as
    // before); true requires hostOwned with a per-output selector,
    // mirroring the Rust capability invariant.
    readonly detachedFullscreenView?: boolean;
    readonly nonOverlayPager: boolean;
    readonly nativeDynamicRoster: boolean;
    // Required: a host must be able to spend a clear focus request
    // (unset the foreground without naming a window) or refuse it
    // through the ordinary feedback lane.
    readonly clearFocus: boolean;
    // Required: host can keep modal dialogs attached to their parent.
    // Renders last, mirroring Rust.
    readonly attachedModalDialogs: boolean;
    readonly unavailableFacts: ReadonlyArray<string>;
}

export interface HandshakeReply {
    readonly adapter: string;
    readonly req: string;
    readonly gen: string | null;
    readonly ready: boolean;
    readonly kind: string;
}

export interface SettingsDiagnostic {
    readonly key: string;
    readonly kind: string;
}

export interface SettingsReply {
    readonly adapter: string;
    readonly gen: string;
    readonly req: string;
    readonly rev: string;
    readonly status: "accepted" | "stale" | "revision-reused";
    readonly diagnostics: ReadonlyArray<SettingsDiagnostic>;
}

export interface ConnectionError {
    readonly kind: string;
    readonly message: string;
    readonly gen: string;
}

const SETUP_ERROR_KEYS = ["gen", "kind", "message", "outcome", "v"] as const;
const BOUND_ERROR_KEYS = [
    "clock", "gen", "gestureAssoc", "gestureSettledAssoc", "kind",
    "message", "nativeInvalid", "outcome", "source", "v",
] as const;

function parseErrorEnvelope(
    text: string,
    wantKeys: ReadonlyArray<string>,
): { record: Record<string, unknown>; error: ConnectionError } | null {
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
    if (!hasExactKeys(r, wantKeys)) {
        return null;
    }
    if (r["v"] !== WORLD_CONNECTION_VERSION || r["outcome"] !== "rejected") {
        return null;
    }
    if (typeof r["kind"] !== "string" || (r["kind"] as string) === "") {
        return null;
    }
    if (typeof r["message"] !== "string" || utf8ByteLength(r["message"] as string) > 4096) {
        return null;
    }
    const gen = r["gen"];
    if (typeof gen !== "string" || gen.length > 64 || (gen !== "" && !isGenerationId(gen))) {
        return null;
    }
    return {
        record: r,
        error: { kind: r["kind"] as string, message: r["message"] as string, gen: gen as string },
    };
}

// Unbound error on the connection setup lane (DiscoverWorld):
// strict five-key {v,outcome,kind,message,gen} without capture watermark,
// clock, or gesture binding.
export function parseSetupError(text: string): ConnectionError | null {
    const parsed = parseErrorEnvelope(text, SETUP_ERROR_KEYS);
    return parsed === null ? null : parsed.error;
}

// Broker-bound rejection on capture, take, and wait paths:
// {v,outcome,kind,message,gen,source,nativeInvalid,clock,gestureAssoc,gestureSettledAssoc}.
// Both associations are always null here (never a fabricated binding).
export function parseConnectionError(text: string): ConnectionError | null {
    const parsed = parseErrorEnvelope(text, BOUND_ERROR_KEYS);
    if (parsed === null) {
        return null;
    }
    const r = parsed.record;
    if (r["source"] !== "") {
        return null;
    }
    if (typeof r["nativeInvalid"] !== "string" || !isCanonicalU64(r["nativeInvalid"] as string)) {
        return null;
    }
    if (typeof r["clock"] !== "string" || !isCanonicalU64(r["clock"] as string)) {
        return null;
    }
    if (r["gestureAssoc"] !== null || r["gestureSettledAssoc"] !== null) {
        return null;
    }
    return parsed.error;
}

function isIdentityText(value: unknown): value is string {
    return (
        typeof value === "string" &&
        value.length > 0 &&
        utf8ByteLength(value) <= 4096 &&
        !value.includes("\0")
    );
}

// Own processId grammar (mirrors valid_own_process_identity_text in
// crates/tiler-core/src/connection.rs): the opaque Id namespace minus the
// window-only absent token. Own identity can never be known-absent.
function isOwnProcessId(value: unknown): value is string {
    return isOpaqueId(value) && value !== ABSENT_PROCESS_ID_TOKEN;
}

function checkUnavailableFacts(facts: unknown): facts is ReadonlyArray<string> {
    if (!Array.isArray(facts)) {
        return false;
    }
    let prev = -1;
    const seen = new Set<string>();
    for (const fact of facts) {
        if (typeof fact !== "string") {
            return false;
        }
        const at = FACT_NAME_CATALOG.indexOf(fact);
        if (at < 0 || seen.has(fact) || at <= prev) {
            return false;
        }
        seen.add(fact);
        prev = at;
    }
    return true;
}

function checkIdentityConsistency(
    identity: { readonly appId: unknown; readonly executable: unknown; readonly processId: unknown },
    unavailable: ReadonlyArray<string>,
): boolean {
    const has = (name: string): boolean => unavailable.indexOf(name) >= 0;
    if (identity.appId !== null && identity.appId !== undefined && !isIdentityText(identity.appId)) {
        return false;
    }
    if (identity.executable !== null && identity.executable !== undefined) {
        if (!isIdentityText(identity.executable)) {
            return false;
        }
        if (has("executable")) {
            return false;
        }
    } else if (!has("executable")) {
        return false;
    }
    if (identity.processId !== null && identity.processId !== undefined) {
        if (!isOwnProcessId(identity.processId)) {
            return false;
        }
        if (has("processId")) {
            return false;
        }
    } else if (!has("processId")) {
        return false;
    }
    return true;
}

function esc(value: string): string {
    return JSON.stringify(value) ?? "null";
}

// Fixed declaration fragment shared by the handshake and GN5 resume
// requests: validates the application identity and capabilities with
// the handshake grammar and renders both objects in contract order.
// Fail-closed (null) on any invalid field.
function handshakeDeclarations(
    identity: ApplicationIdentity,
    capabilities: HostCapabilities,
): string | null {
    if (
        (identity.appId !== null && !isIdentityText(identity.appId)) ||
        (identity.executable !== null && !isIdentityText(identity.executable)) ||
        (identity.processId !== null && !isOwnProcessId(identity.processId))
    ) {
        return null;
    }
    if (!checkUnavailableFacts(capabilities.unavailableFacts)) {
        return null;
    }
    if (
        !checkIdentityConsistency(identity, capabilities.unavailableFacts)
    ) {
        return null;
    }
    if (
        typeof capabilities.hostOwned !== "boolean" ||
        typeof capabilities.equalCount !== "boolean" ||
        typeof capabilities.sharedNativeRoster !== "boolean" ||
        typeof capabilities.birthClear !== "boolean" ||
        (capabilities.nativeSelectorScope !== "per-output" &&
            capabilities.nativeSelectorScope !== "all-outputs" &&
            capabilities.nativeSelectorScope !== "primary-only") ||
        typeof capabilities.windowSuppression !== "boolean" ||
        typeof capabilities.stateNeutralSuppression !== "boolean" ||
        typeof capabilities.levelTriggeredVisibility !== "boolean" ||
        typeof capabilities.maximize !== "boolean" ||
        typeof capabilities.fullscreen !== "boolean" ||
        typeof capabilities.nativeSticky !== "boolean" ||
        typeof capabilities.above !== "boolean" ||
        typeof capabilities.warp !== "boolean" ||
        typeof capabilities.tiledFloatTransfer !== "boolean" ||
        (capabilities.detachedFullscreenView !== undefined &&
            typeof capabilities.detachedFullscreenView !== "boolean") ||
        typeof capabilities.nonOverlayPager !== "boolean" ||
        typeof capabilities.nativeDynamicRoster !== "boolean" ||
        typeof capabilities.clearFocus !== "boolean" ||
        typeof capabilities.attachedModalDialogs !== "boolean"
    ) {
        return null;
    }
    const detachedFullscreenView = capabilities.detachedFullscreenView ?? false;
    if (
        detachedFullscreenView &&
        (!capabilities.hostOwned || capabilities.nativeSelectorScope !== "per-output")
    ) {
        return null;
    }
    if (
        capabilities.nativeDynamicRoster &&
        (!capabilities.hostOwned ||
            !(capabilities.nativeSelectorScope === "all-outputs" ||
                capabilities.nativeSelectorScope === "primary-only"))
    ) {
        return null;
    }
    if (
        (capabilities.stateNeutralSuppression || capabilities.levelTriggeredVisibility) &&
        (capabilities.hostOwned || !capabilities.windowSuppression)
    ) {
        return null;
    }
    const id = (v: string | null): string => (v === null ? "null" : esc(v));
    const facts = capabilities.unavailableFacts.map(esc).join(",");
    return (
        `"applicationIdentity":{"appId":${id(identity.appId)},"executable":${id(identity.executable)},"processId":${id(identity.processId)}},` +
        `"capabilities":{"hostOwned":${capabilities.hostOwned},"equalCount":${capabilities.equalCount},"sharedNativeRoster":${capabilities.sharedNativeRoster},` +
        `"birthClear":${capabilities.birthClear},"nativeSelectorScope":${esc(capabilities.nativeSelectorScope)},` +
        `"windowSuppression":${capabilities.windowSuppression},"maximize":${capabilities.maximize},` +
        `"fullscreen":${capabilities.fullscreen},"nativeSticky":${capabilities.nativeSticky},` +
        `"above":${capabilities.above},"warp":${capabilities.warp},` +
        `"tiledFloatTransfer":${capabilities.tiledFloatTransfer},"unavailableFacts":[${facts}],` +
        `"detachedFullscreenView":${detachedFullscreenView},"nonOverlayPager":${capabilities.nonOverlayPager},"nativeDynamicRoster":${capabilities.nativeDynamicRoster},"stateNeutralSuppression":${capabilities.stateNeutralSuppression},"levelTriggeredVisibility":${capabilities.levelTriggeredVisibility},"clearFocus":${capabilities.clearFocus},"attachedModalDialogs":${capabilities.attachedModalDialogs}}`
    );
}

// Exact v4 handshake request. Fail-closed (null) on any invalid field:
// the entry never sends a malformed handshake.
export function buildHandshakeRequest(
    adapter: string,
    req: string,
    identity: ApplicationIdentity,
    capabilities: HostCapabilities,
): string | null {
    if (!isOpaqueId(adapter) || !isOpaqueId(req)) {
        return null;
    }
    const declarations = handshakeDeclarations(identity, capabilities);
    if (declarations === null) {
        return null;
    }
    const out =
        `{"type":"handshake","v":${WORLD_CONNECTION_VERSION},"adapter":${esc(adapter)},"req":${esc(req)},` +
        `${declarations}}`;
    if (utf8ByteLength(out) > WORLD_MAX_REQUEST_BYTES) {
        return null;
    }
    return out;
}

const HANDSHAKE_KINDS: ReadonlySet<string> = new Set([
    "malformed",
    "oversized",
    "snapshot-invalid",
    "unknown-field",
    "unknown-value",
    "unsupported-version",
    "owner-invalid",
    "correlation-invalid",
    "generation-mismatch",
    "observation-stale",
    "request-superseded",
    "request-reused",
    "reply-oversize",
    "revision-exhausted",
    "creation-exhausted",
]);

// Exact v4 handshake-reply parse, mirroring the Rust shape rule: accepted
// handshakes carry ready:false with a non-null generation and empty kind;
// refusals carry ready:false with a null generation and a non-empty kind;
// ready:true with a non-null generation and empty kind is wire-valid but
// never binds here (the entry only accepts ready:false). Any other
// combination refuses. The reply byte bound runs before JSON.parse.
export function parseHandshakeReply(text: string): HandshakeReply | null {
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
    if (!hasExactKeys(r, ["adapter", "gen", "kind", "req", "ready", "type", "v"])) {
        return null;
    }
    if (r["type"] !== "handshake-reply" || r["v"] !== WORLD_CONNECTION_VERSION) {
        return null;
    }
    if (!isOpaqueId(r["adapter"]) || !isOpaqueId(r["req"])) {
        return null;
    }
    const gen = r["gen"];
    if (gen !== null && !isGenerationId(gen)) {
        return null;
    }
    if (typeof r["ready"] !== "boolean") {
        return null;
    }
    const ready = r["ready"] as boolean;
    if (typeof r["kind"] !== "string") {
        return null;
    }
    const kind = r["kind"] as string;
    if (kind !== "" && !HANDSHAKE_KINDS.has(kind)) {
        return null;
    }
    if (ready && (gen === null || kind !== "")) {
        return null;
    }
    if (!ready && kind !== "" && gen !== null) {
        return null;
    }
    if (!ready && kind === "" && gen === null) {
        return null;
    }
    return {
        adapter: r["adapter"] as string,
        req: r["req"] as string,
        gen: gen as string | null,
        ready,
        kind,
    };
}

// Canonical settings key order (mirrors the Rust SETTINGS_ORDER); unknown
// keys ride after, sorted. Unsupported cursor warp and unsourced border/
// underlay presentation keys are omitted; the core backfills their defaults.
export const SETTINGS_KEY_ORDER: ReadonlyArray<string> = [
    "gap",
    "outer",
    "defaultTiled",
    "mode",
    "sameAxis",
    "bornMaximized",
    "predicate",
    "refill",
    "switchTarget",
    "freshPlacement",
    "focusFollowsCursor",
    "cursorWarp",
    "borderEnabled",
    "underlayEnabled",
    "borderWidth",
    "borderGap",
    "borderRadius",
    "underlayExtension",
];

function orderSettingKeys(keys: ReadonlyArray<string>): string[] {
    const known = SETTINGS_KEY_ORDER.filter((k) => keys.indexOf(k) >= 0);
    const extra = keys.filter((k) => SETTINGS_KEY_ORDER.indexOf(k) < 0).sort();
    return [...known, ...extra];
}

function isFiniteJsonNumber(value: unknown): value is number {
    return typeof value === "number" && Number.isFinite(value);
}

function checkSettingValue(value: unknown): boolean {
    if (value === null || typeof value === "boolean" || typeof value === "string") {
        return true;
    }
    if (typeof value === "number") {
        return isFiniteJsonNumber(value);
    }
    if (Array.isArray(value)) {
        return (value as ReadonlyArray<unknown>).every(checkSettingValue);
    }
    if (typeof value === "object") {
        return Object.keys(value as Record<string, unknown>).every(
            (k) => checkSettingValue((value as Record<string, unknown>)[k]),
        );
    }
    return false;
}

// Exact v4 settings request. Values ride raw (no adapter clamp/default:
// the core validates each field); direct keys over 4096 UTF-8 bytes, duplicate
// keys, and non-finite numbers fail closed. rev is the independent per-lifetime
// settings revision (canonical u64, never the report/capture sequence).
export function buildSettingsRequest(
    adapter: string,
    gen: string,
    req: string,
    rev: string,
    values: ReadonlyArray<readonly [string, unknown]>,
): string | null {
    if (!isOpaqueId(adapter) || !isOpaqueId(req) || !isGenerationId(gen)) {
        return null;
    }
    if (!isCanonicalU64(rev)) {
        return null;
    }
    const seen = new Set<string>();
    for (const [key, value] of values) {
        if (typeof key !== "string" || utf8ByteLength(key) > 4096 || seen.has(key)) {
            return null;
        }
        seen.add(key);
        if (!checkSettingValue(value)) {
            return null;
        }
    }
    const ordered = orderSettingKeys([...seen]);
    const byKey = new Map<string, unknown>(values.map(([k, v]) => [k, v] as [string, unknown]));
    const body = ordered
        .map((k) => `${esc(k)}:${JSON.stringify(byKey.get(k) as unknown) ?? "null"}`)
        .join(",");
    const out =
        `{"type":"settings","v":${WORLD_CONNECTION_VERSION},"adapter":${esc(adapter)},` +
        `"gen":${esc(gen)},"req":${esc(req)},"rev":${esc(rev)},"values":{${body}}}`;
    if (utf8ByteLength(out) > WORLD_MAX_REQUEST_BYTES) {
        return null;
    }
    return out;
}

const SETTINGS_STATUSES: ReadonlySet<string> = new Set(["accepted", "stale", "revision-reused"]);
const SETTINGS_DIAGNOSTIC_KINDS: ReadonlySet<string> = new Set([
    "missing",
    "unknown-field",
    "wrong-type",
    "out-of-range",
    "unknown-value",
    "restart-required",
    "unsupported-mode",
    "unsupported-capability",
]);

// Exact v4 settings-reply parse: full envelope correlation plus revision
// disposition plus at most one diagnostic per affected catalog key. The
// reply byte bound runs before JSON.parse.
export function parseSettingsReply(text: string): SettingsReply | null {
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
    if (!hasExactKeys(r, ["adapter", "diagnostics", "gen", "req", "rev", "status", "type", "v"])) {
        return null;
    }
    if (r["type"] !== "settings-reply" || r["v"] !== WORLD_CONNECTION_VERSION) {
        return null;
    }
    if (!isOpaqueId(r["adapter"]) || !isOpaqueId(r["req"]) || !isGenerationId(r["gen"])) {
        return null;
    }
    if (typeof r["rev"] !== "string" || !isCanonicalU64(r["rev"] as string)) {
        return null;
    }
    if (typeof r["status"] !== "string" || !SETTINGS_STATUSES.has(r["status"] as string)) {
        return null;
    }
    if (!Array.isArray(r["diagnostics"])) {
        return null;
    }
    const seen = new Set<string>();
    const diagnostics: SettingsDiagnostic[] = [];
    for (const entry of r["diagnostics"] as ReadonlyArray<unknown>) {
        if (typeof entry !== "object" || entry === null || Array.isArray(entry)) {
            return null;
        }
        const d = entry as Record<string, unknown>;
        if (!hasExactKeys(d, ["key", "kind"])) {
            return null;
        }
        if (typeof d["key"] !== "string" || utf8ByteLength(d["key"] as string) > 4096 || seen.has(d["key"] as string)) {
            return null;
        }
        if (typeof d["kind"] !== "string" || !SETTINGS_DIAGNOSTIC_KINDS.has(d["kind"] as string)) {
            return null;
        }
        seen.add(d["key"] as string);
        diagnostics.push({ key: d["key"] as string, kind: d["kind"] as string });
    }
    return {
        adapter: r["adapter"] as string,
        gen: r["gen"] as string,
        req: r["req"] as string,
        rev: r["rev"] as string,
        status: r["status"] as "accepted" | "stale" | "revision-reused",
        diagnostics,
    };
}

// --- GN5 GNOME lock lifecycle (closed DiscoverWorld arms) -----------------
// Suspend/reset hints and resume requests ride the discovery lane next to
// the handshake; the hint acknowledgement (`lifecycle-reply`) is distinct
// from the resume grant (`resume-reply`, `ready` literally false). The
// resume declarations reuse the handshake grammar above. Session state
// and dispatch stay with the broker; these codecs are pure wire shapes.

export type LifecycleHintKind = "suspend-for-lock" | "reset";

export interface LifecycleHint {
    readonly kind: LifecycleHintKind;
    readonly adapter: string;
    readonly req: string;
    readonly gen: string;
}

export interface ResumeRequest {
    readonly adapter: string;
    readonly req: string;
    readonly applicationIdentity: ApplicationIdentity;
    readonly capabilities: HostCapabilities;
    readonly workspaceCount: number;
}

export interface LifecycleReply {
    readonly adapter: string;
    readonly req: string;
    readonly gen: string;
}

export interface ResumeReply {
    readonly adapter: string;
    readonly req: string;
    readonly gen: string;
    readonly ready: false;
    readonly sourceFloor: string;
    readonly clock: string;
    readonly settingsRev: string;
    readonly nativeRoster: ReadonlyArray<string>;
}

export type LifecycleErrorKind = "resume-unavailable" | "resume-proof-failed" | "lifecycle-unavailable";

export interface LifecycleSetupError {
    readonly kind: "resume-unavailable" | "lifecycle-unavailable";
    readonly message: string;
    readonly gen: string;
}

export interface LifecycleBoundError {
    readonly kind: "resume-proof-failed" | "lifecycle-unavailable";
    readonly message: string;
    readonly gen: string;
    readonly source: string;
    readonly nativeInvalid: string;
    readonly clock: string;
}

// Physical workspace bound shared by the resume workspaceCount and the
// grant nativeRoster (contract: 1..=256 including the trailing spare).
export const MAX_LIFECYCLE_WORKSPACES = 256;

const LIFECYCLE_SETUP_KINDS: ReadonlySet<string> = new Set([
    "resume-unavailable",
    "lifecycle-unavailable",
]);
const LIFECYCLE_BOUND_KINDS: ReadonlySet<string> = new Set([
    "resume-proof-failed",
    "lifecycle-unavailable",
]);

// Duplicate-key scan for lifecycle texts only. The other connection
// parsers above keep their established JSON.parse behaviour; lifecycle
// decoders mirror the Rust strict parser, which refuses duplicate keys
// at every depth, so a duplicate (or malformed spelling, which the
// caller's JSON.parse would refuse anyway) fails closed here first.
// Depth is capped so adversarial nesting cannot exhaust the stack.
// The scan also mirrors Rust on the two spellings JSON.parse is laxer
// about: numeric lexemes (fraction/exponent forms such as 1.0 or 1e0
// pass Number checks in JS but refuse Rust's as_u64 decode, and the
// closed arms carry canonical non-negative integers only) and lone
// surrogates in string escapes (accepted by JSON.parse, refused by
// serde_json).
function scanJsonStringEnd(text: string, start: number): { value: string; next: number } | null {
    let i = start + 1;
    let out = "";
    while (i < text.length) {
        const ch = text[i] as string;
        if (ch === '"') {
            return { value: out, next: i + 1 };
        }
        if (ch === "\\") {
            const esc = text[i + 1];
            if (esc === undefined) {
                return null;
            }
            if (esc === "u") {
                const hex = text.slice(i + 2, i + 6);
                if (!/^[0-9a-fA-F]{4}$/.test(hex)) {
                    return null;
                }
                const code = Number.parseInt(hex, 16);
                if (code >= 0xd800 && code <= 0xdbff) {
                    if (text[i + 6] !== "\\" || text[i + 7] !== "u") {
                        return null;
                    }
                    const lowHex = text.slice(i + 8, i + 12);
                    if (!/^[0-9a-fA-F]{4}$/.test(lowHex)) {
                        return null;
                    }
                    const low = Number.parseInt(lowHex, 16);
                    if (low < 0xdc00 || low > 0xdfff) {
                        return null;
                    }
                    out += String.fromCharCode(code, low);
                    i += 12;
                    continue;
                }
                if (code >= 0xdc00 && code <= 0xdfff) {
                    return null;
                }
                out += String.fromCharCode(code);
                i += 6;
                continue;
            }
            const mapped: Record<string, string> = {
                '"': '"', "\\": "\\", "/": "/", b: "\b", f: "\f", n: "\n", r: "\r", t: "\t",
            };
            const replacement = mapped[esc];
            if (replacement === undefined) {
                return null;
            }
            out += replacement;
            i += 2;
            continue;
        }
        const codeUnit = ch.charCodeAt(0);
        if (codeUnit < 0x20) {
            return null;
        }
        if (codeUnit >= 0xd800 && codeUnit <= 0xdbff) {
            const next = text.charCodeAt(i + 1);
            if (!(next >= 0xdc00 && next <= 0xdfff)) {
                return null;
            }
            out += ch + (text[i + 1] as string);
            i += 2;
            continue;
        }
        if (codeUnit >= 0xdc00 && codeUnit <= 0xdfff) {
            return null;
        }
        out += ch;
        i += 1;
    }
    return null;
}

function skipJsonWhitespace(text: string, start: number): number {
    let i = start;
    while (i < text.length) {
        const ch = text[i] as string;
        if (ch !== " " && ch !== "\t" && ch !== "\n" && ch !== "\r") {
            break;
        }
        i += 1;
    }
    return i;
}

function scanJsonValueEnd(text: string, start: number, depth: number): number | null {
    if (depth > 512) {
        return null;
    }
    const i = skipJsonWhitespace(text, start);
    if (i >= text.length) {
        return null;
    }
    const ch = text[i] as string;
    if (ch === '"') {
        const scanned = scanJsonStringEnd(text, i);
        return scanned === null ? null : scanned.next;
    }
    if (ch === "{") {
        let pos = skipJsonWhitespace(text, i + 1);
        if (text[pos] === "}") {
            return pos + 1;
        }
        const seen = new Set<string>();
        for (;;) {
            pos = skipJsonWhitespace(text, pos);
            if (text[pos] !== '"') {
                return null;
            }
            const key = scanJsonStringEnd(text, pos);
            if (key === null || seen.has(key.value)) {
                return null;
            }
            seen.add(key.value);
            pos = skipJsonWhitespace(text, key.next);
            if (text[pos] !== ":") {
                return null;
            }
            const valueEnd = scanJsonValueEnd(text, pos + 1, depth + 1);
            if (valueEnd === null) {
                return null;
            }
            pos = skipJsonWhitespace(text, valueEnd);
            if (text[pos] === "}") {
                return pos + 1;
            }
            if (text[pos] !== ",") {
                return null;
            }
            pos += 1;
        }
    }
    if (ch === "[") {
        let pos = skipJsonWhitespace(text, i + 1);
        if (text[pos] === "]") {
            return pos + 1;
        }
        for (;;) {
            const valueEnd = scanJsonValueEnd(text, pos, depth + 1);
            if (valueEnd === null) {
                return null;
            }
            pos = skipJsonWhitespace(text, valueEnd);
            if (text[pos] === "]") {
                return pos + 1;
            }
            if (text[pos] !== ",") {
                return null;
            }
            pos += 1;
        }
    }
    let end = i;
    while (end < text.length) {
        const c = text[end] as string;
        if (c === " " || c === "\t" || c === "\n" || c === "\r" || c === "," || c === "}" || c === "]") {
            break;
        }
        end += 1;
    }
    if (end <= i) {
        return null;
    }
    const token = text.slice(i, end);
    if (token === "true" || token === "false" || token === "null") {
        return end;
    }
    return /^(0|[1-9][0-9]*)$/.test(token) ? end : null;
}

function hasDuplicateOrMalformedJson(text: string): boolean {
    const end = scanJsonValueEnd(text, 0, 0);
    if (end === null) {
        return true;
    }
    return skipJsonWhitespace(text, end) !== text.length;
}

function parseLifecycleObject(text: string, maxBytes: number): Record<string, unknown> | null {
    if (utf8ByteLength(text) > maxBytes || hasDuplicateOrMalformedJson(text)) {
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
    return value as Record<string, unknown>;
}

// Exact v4 suspend/reset hint. Fail-closed (null) on any invalid field.
export function buildLifecycleHint(
    kind: LifecycleHintKind,
    adapter: string,
    req: string,
    gen: string,
): string | null {
    if (kind !== "suspend-for-lock" && kind !== "reset") {
        return null;
    }
    if (!isOpaqueId(adapter) || !isOpaqueId(req) || !isGenerationId(gen)) {
        return null;
    }
    const out =
        `{"type":${esc(kind)},"v":${WORLD_CONNECTION_VERSION},"adapter":${esc(adapter)},` +
        `"req":${esc(req)},"gen":${esc(gen)}}`;
    if (utf8ByteLength(out) > WORLD_MAX_REQUEST_BYTES) {
        return null;
    }
    return out;
}

// Exact v4 resume request from the new enable lifetime: the fixed
// handshake declarations plus the physical workspace count (JSON
// integer 1..=256 including the trailing spare).
export function buildResumeRequest(
    adapter: string,
    req: string,
    identity: ApplicationIdentity,
    capabilities: HostCapabilities,
    workspaceCount: number,
): string | null {
    if (!isOpaqueId(adapter) || !isOpaqueId(req)) {
        return null;
    }
    if (
        typeof workspaceCount !== "number" ||
        !Number.isInteger(workspaceCount) ||
        workspaceCount < 1 ||
        workspaceCount > MAX_LIFECYCLE_WORKSPACES
    ) {
        return null;
    }
    const declarations = handshakeDeclarations(identity, capabilities);
    if (declarations === null) {
        return null;
    }
    const out =
        `{"type":"resume","v":${WORLD_CONNECTION_VERSION},"adapter":${esc(adapter)},` +
        `"req":${esc(req)},${declarations},"workspaceCount":${workspaceCount}}`;
    if (utf8ByteLength(out) > WORLD_MAX_REQUEST_BYTES) {
        return null;
    }
    return out;
}

// Strict v4 suspend/reset hint parse (closed arm: exact keys and type).
export function parseLifecycleHint(text: string): LifecycleHint | null {
    const r = parseLifecycleObject(text, WORLD_MAX_REQUEST_BYTES);
    if (r === null || !hasExactKeys(r, ["type", "v", "adapter", "req", "gen"])) {
        return null;
    }
    if (r["v"] !== WORLD_CONNECTION_VERSION) {
        return null;
    }
    const kind = r["type"];
    if (kind !== "suspend-for-lock" && kind !== "reset") {
        return null;
    }
    if (!isOpaqueId(r["adapter"]) || !isOpaqueId(r["req"]) || !isGenerationId(r["gen"])) {
        return null;
    }
    return {
        kind: kind as LifecycleHintKind,
        adapter: r["adapter"] as string,
        req: r["req"] as string,
        gen: r["gen"] as string,
    };
}

// Strict v4 resume request parse: exact keys, handshake-grammar
// declarations (identity support coupling and capability invariants
// included), and an integer workspace count in 1..=256.
export function parseResumeRequest(text: string): ResumeRequest | null {
    const r = parseLifecycleObject(
        text,
        WORLD_MAX_REQUEST_BYTES,
    );
    if (
        r === null ||
        !hasExactKeys(r, [
            "type", "v", "adapter", "req", "applicationIdentity", "capabilities", "workspaceCount",
        ])
    ) {
        return null;
    }
    if (r["type"] !== "resume" || r["v"] !== WORLD_CONNECTION_VERSION) {
        return null;
    }
    if (!isOpaqueId(r["adapter"]) || !isOpaqueId(r["req"])) {
        return null;
    }
    const identityValue = r["applicationIdentity"];
    if (typeof identityValue !== "object" || identityValue === null || Array.isArray(identityValue)) {
        return null;
    }
    const identityRecord = identityValue as Record<string, unknown>;
    if (!hasExactKeys(identityRecord, ["appId", "executable", "processId"])) {
        return null;
    }
    const identityText = (value: unknown, ownProcess: boolean): string | null | undefined => {
        if (value === null) {
            return null;
        }
        if (ownProcess) {
            return isOwnProcessId(value) ? (value as string) : undefined;
        }
        return isIdentityText(value) ? (value as string) : undefined;
    };
    const appId = identityText(identityRecord["appId"], false);
    const executable = identityText(identityRecord["executable"], false);
    const processId = identityText(identityRecord["processId"], true);
    if (appId === undefined || executable === undefined || processId === undefined) {
        return null;
    }
    const applicationIdentity: ApplicationIdentity = { appId, executable, processId };
    const capabilitiesValue = r["capabilities"];
    if (typeof capabilitiesValue !== "object" || capabilitiesValue === null || Array.isArray(capabilitiesValue)) {
        return null;
    }
    const cm = capabilitiesValue as Record<string, unknown>;
    if (
        !hasExactKeys(cm, [
            "hostOwned", "equalCount", "sharedNativeRoster", "birthClear", "nativeSelectorScope",
            "windowSuppression", "maximize", "fullscreen", "nativeSticky", "above", "warp",
            "tiledFloatTransfer", "unavailableFacts", "detachedFullscreenView", "nonOverlayPager",
            "nativeDynamicRoster", "stateNeutralSuppression", "levelTriggeredVisibility",
            "clearFocus", "attachedModalDialogs",
        ])
    ) {
        return null;
    }
    const booleanKeys = [
        "hostOwned", "equalCount", "sharedNativeRoster", "birthClear", "windowSuppression",
        "maximize", "fullscreen", "nativeSticky", "above", "warp", "tiledFloatTransfer",
        "detachedFullscreenView", "nonOverlayPager", "nativeDynamicRoster",
        "stateNeutralSuppression", "levelTriggeredVisibility", "clearFocus", "attachedModalDialogs",
    ] as const;
    for (const key of booleanKeys) {
        if (typeof cm[key] !== "boolean") {
            return null;
        }
    }
    const scope = cm["nativeSelectorScope"];
    if (scope !== "per-output" && scope !== "all-outputs" && scope !== "primary-only") {
        return null;
    }
    if (!checkUnavailableFacts(cm["unavailableFacts"])) {
        return null;
    }
    if (
        !checkIdentityConsistency(
            {
                appId: identityRecord["appId"],
                executable: identityRecord["executable"],
                processId: identityRecord["processId"],
            },
            cm["unavailableFacts"],
        )
    ) {
        return null;
    }
    const hostOwned = cm["hostOwned"] as boolean;
    const detachedFullscreenView = cm["detachedFullscreenView"] as boolean;
    if (detachedFullscreenView && !(hostOwned && scope === "per-output")) {
        return null;
    }
    const nativeDynamicRoster = cm["nativeDynamicRoster"] as boolean;
    if (
        nativeDynamicRoster &&
        !(hostOwned && (scope === "all-outputs" || scope === "primary-only"))
    ) {
        return null;
    }
    const stateNeutralSuppression = cm["stateNeutralSuppression"] as boolean;
    const levelTriggeredVisibility = cm["levelTriggeredVisibility"] as boolean;
    if (
        (stateNeutralSuppression || levelTriggeredVisibility) &&
        (hostOwned || !(cm["windowSuppression"] as boolean))
    ) {
        return null;
    }
    const capabilities: HostCapabilities = {
        hostOwned,
        equalCount: cm["equalCount"] as boolean,
        sharedNativeRoster: cm["sharedNativeRoster"] as boolean,
        birthClear: cm["birthClear"] as boolean,
        nativeSelectorScope: scope,
        windowSuppression: cm["windowSuppression"] as boolean,
        maximize: cm["maximize"] as boolean,
        fullscreen: cm["fullscreen"] as boolean,
        nativeSticky: cm["nativeSticky"] as boolean,
        above: cm["above"] as boolean,
        warp: cm["warp"] as boolean,
        tiledFloatTransfer: cm["tiledFloatTransfer"] as boolean,
        detachedFullscreenView,
        nonOverlayPager: cm["nonOverlayPager"] as boolean,
        nativeDynamicRoster,
        stateNeutralSuppression,
        levelTriggeredVisibility,
        clearFocus: cm["clearFocus"] as boolean,
        attachedModalDialogs: cm["attachedModalDialogs"] as boolean,
        unavailableFacts: cm["unavailableFacts"] as ReadonlyArray<string>,
    };
    const workspaceCount = r["workspaceCount"];
    if (
        typeof workspaceCount !== "number" ||
        !Number.isInteger(workspaceCount) ||
        workspaceCount < 1 ||
        workspaceCount > MAX_LIFECYCLE_WORKSPACES
    ) {
        return null;
    }
    return {
        adapter: r["adapter"] as string,
        req: r["req"] as string,
        applicationIdentity,
        capabilities,
        workspaceCount: workspaceCount as number,
    };
}

// Strict v4 hint acknowledgement parse (closed arm: exact keys and type).
export function parseLifecycleReply(text: string): LifecycleReply | null {
    const r = parseLifecycleObject(text, WORLD_MAX_REPLY_BYTES);
    if (r === null || !hasExactKeys(r, ["type", "v", "adapter", "req", "gen"])) {
        return null;
    }
    if (r["type"] !== "lifecycle-reply" || r["v"] !== WORLD_CONNECTION_VERSION) {
        return null;
    }
    if (!isOpaqueId(r["adapter"]) || !isOpaqueId(r["req"]) || !isGenerationId(r["gen"])) {
        return null;
    }
    return {
        adapter: r["adapter"] as string,
        req: r["req"] as string,
        gen: r["gen"] as string,
    };
}

// Strict v4 resume grant parse: `ready` literally false, three quoted
// canonical counters, and a non-empty roster of at most 256 distinct
// native workspace ids (the opaque-id grammar).
export function parseResumeReply(text: string): ResumeReply | null {
    const r = parseLifecycleObject(text, WORLD_MAX_REPLY_BYTES);
    if (
        r === null ||
        !hasExactKeys(r, [
            "type", "v", "adapter", "req", "gen", "ready", "sourceFloor", "clock",
            "settingsRev", "nativeRoster",
        ])
    ) {
        return null;
    }
    if (r["type"] !== "resume-reply" || r["v"] !== WORLD_CONNECTION_VERSION) {
        return null;
    }
    if (!isOpaqueId(r["adapter"]) || !isOpaqueId(r["req"]) || !isGenerationId(r["gen"])) {
        return null;
    }
    if (r["ready"] !== false) {
        return null;
    }
    if (
        typeof r["sourceFloor"] !== "string" ||
        !isCanonicalU64(r["sourceFloor"] as string) ||
        typeof r["clock"] !== "string" ||
        !isCanonicalU64(r["clock"] as string) ||
        typeof r["settingsRev"] !== "string" ||
        !isCanonicalU64(r["settingsRev"] as string)
    ) {
        return null;
    }
    const roster = r["nativeRoster"];
    if (!Array.isArray(roster) || roster.length === 0 || roster.length > MAX_LIFECYCLE_WORKSPACES) {
        return null;
    }
    const seen = new Set<string>();
    const nativeRoster: string[] = [];
    for (const entry of roster as ReadonlyArray<unknown>) {
        if (!isOpaqueId(entry) || seen.has(entry as string)) {
            return null;
        }
        seen.add(entry as string);
        nativeRoster.push(entry as string);
    }
    return {
        adapter: r["adapter"] as string,
        req: r["req"] as string,
        gen: r["gen"] as string,
        ready: false,
        sourceFloor: r["sourceFloor"] as string,
        clock: r["clock"] as string,
        settingsRev: r["settingsRev"] as string,
        nativeRoster,
    };
}

// Lifecycle setup refusal on the existing five-key envelope: the
// resume proof token never rides setup, and `resume-unavailable`
// always carries empty `gen`.
export function parseLifecycleSetupError(text: string): LifecycleSetupError | null {
    if (utf8ByteLength(text) > WORLD_MAX_REPLY_BYTES || hasDuplicateOrMalformedJson(text)) {
        return null;
    }
    const parsed = parseSetupError(text);
    if (parsed === null || !LIFECYCLE_SETUP_KINDS.has(parsed.kind)) {
        return null;
    }
    if (parsed.kind === "resume-unavailable" && parsed.gen !== "") {
        return null;
    }
    return {
        kind: parsed.kind as LifecycleSetupError["kind"],
        message: parsed.message,
        gen: parsed.gen,
    };
}

// Lifecycle bound refusal on the existing ten-key capture envelope:
// setup body plus source/nativeInvalid/clock and null associations.
// `resume-unavailable` never rides the bound envelope.
export function parseLifecycleBoundError(text: string): LifecycleBoundError | null {
    const r = parseLifecycleObject(text, WORLD_MAX_REPLY_BYTES);
    if (r === null || !hasExactKeys(r, [...BOUND_ERROR_KEYS])) {
        return null;
    }
    if (r["v"] !== WORLD_CONNECTION_VERSION || r["outcome"] !== "rejected") {
        return null;
    }
    if (typeof r["kind"] !== "string" || !LIFECYCLE_BOUND_KINDS.has(r["kind"] as string)) {
        return null;
    }
    if (typeof r["message"] !== "string" || utf8ByteLength(r["message"] as string) > 4096) {
        return null;
    }
    if (!isGenerationId(r["gen"])) {
        return null;
    }
    if (
        typeof r["source"] !== "string" ||
        (r["source"] !== "" && !isCorrelationId(r["source"]))
    ) {
        return null;
    }
    if (
        typeof r["nativeInvalid"] !== "string" ||
        !isCanonicalU64(r["nativeInvalid"] as string) ||
        typeof r["clock"] !== "string" ||
        !isCanonicalU64(r["clock"] as string)
    ) {
        return null;
    }
    if (r["gestureAssoc"] !== null || r["gestureSettledAssoc"] !== null) {
        return null;
    }
    return {
        kind: r["kind"] as LifecycleBoundError["kind"],
        message: r["message"] as string,
        gen: r["gen"] as string,
        source: r["source"] as string,
        nativeInvalid: r["nativeInvalid"] as string,
        clock: r["clock"] as string,
    };
}
