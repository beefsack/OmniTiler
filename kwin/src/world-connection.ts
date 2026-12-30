// KWin host supply for the shared World v4 connection client
// (ts/world-client/src/connection.ts): the fixed own-process identity
// token, the KWin unavailable-fact set, the default KWin capabilities,
// and the native-PID mapping. The wire codecs, reply parsers, and the
// host-neutral ApplicationIdentity/HostCapabilities shapes live in the
// shared package; this module only supplies KWin's truthful values and
// native process probing, and never re-exports the shared codecs.

import {
    ABSENT_PROCESS_ID_TOKEN,
    isOpaqueId,
    type ApplicationIdentity,
    type HostCapabilities,
} from "../../ts/world-client/src/index";

// Fixed own-process identity token. The KWin scripting surface exposes no
// own-PID, executable-path, or bundle-id API (verified against the v6.8.1
// and v6.6.0 pins: `Window::pid` is per-window only, the base returns -1,
// and no script global names the host process), and the adapter performs
// no D-Bus own-PID lookup: the native -1 sentinel below is the only
// own-process evidence. The token is grammar-valid in the opaque Id
// namespace (lowercase, hyphen, length 13), so it carries exactly like a
// native decimal PID without ever colliding with one.
export const OWN_PROCESS_ID_TOKEN = "kwin-internal";

// Fixed KWin host capabilities (hard host limits, never per-report
// values). Truthful per the script-API and actuator audit: host-owned
// native domains, equal-count virtual desktops, and automatic birth clear
// hold; the native selector scope follows the 6.7 per-output API
// (`supportsPerOutputDesktops`: per-output where the read method exists,
// all-outputs on the 6.6 floor, where per-output requests degrade to
// shared). Independent recoverable per-window hide is NOT claimed: the
// adapter owns no minimize/hide setter, minimized windows hold fail-closed
// in world-apply, and native `hidden` only aliases into eligibility, so
// windowSuppression is false and selection rides the host-owned native
// route. The core above-owner route IS claimed: the adapter carries
// StateTarget actuation plus persist-before-write preimages, while the
// automatic keepAbove in world-native is retired (dormant helpers stay
// for the separate cull; no local classification writes), so above is
// true.
// Native maximize (setMaximize/maximizeMode), fullscreen (fullScreen),
// sticky (onAllDesktops), and tiled-float transfer (float intent store)
// have real actuators and stay true; cursor warp is false (the adapter
// never warps, warpRequest stays null, desired warps only log). Unavailable
// classification inputs are exactly the script-unreadable ones: no
// privileged, activationInhibited, toolWindow, or owned flags, no
// activationPolicy/layer/shellSurface, and no executable identity producer (processId
// IS supported via the pid map below; `resizable` stays supported via the
// script `resizeable` bool, src/window.h:541 at the v6.6.0 pin).
export const KWIN_UNAVAILABLE_FACTS: ReadonlyArray<string> = [
    "privileged",
    "activationInhibited",
    "toolWindow",
    "owned",
    "executable",
    "activationPolicy",
    "layer",
    "shellSurface",
];

// The caller samples the host option at discovery. The negotiated scope is
// immutable until the next handshake; it is not the user's workspace mode.
export function defaultKwinCapabilities(nativePerOutput: boolean = false): HostCapabilities {
    return {
        hostOwned: true,
        equalCount: true,
        sharedNativeRoster: true,
        birthClear: true,
        nativeSelectorScope: nativePerOutput === true ? "per-output" : "all-outputs",
        windowSuppression: false,
        stateNeutralSuppression: false,
        levelTriggeredVisibility: false,
        maximize: true,
        fullscreen: true,
        nativeSticky: true,
        above: true,
        warp: false,
        tiledFloatTransfer: true,
        // The tray workspace list is an OS-hosted panel surface that never
        // draws over fullscreen content, so core retains every output's
        // ring under focused-fullscreen suspension (world-contract lists
        // KDE true for the tray workspace list).
        nonOverlayPager: true,
        nativeDynamicRoster: false,
        clearFocus: false,
        attachedModalDialogs: false,
        unavailableFacts: [...KWIN_UNAVAILABLE_FACTS],
    };
}

// The fixed own application identity for this connection: null appId (no
// truthful native bundle/application id in the script surface, never a
// fallback verdict), null executable (no producer, declared unavailable),
// and the fixed processId token (supported, never null).
export function ownApplicationIdentity(): ApplicationIdentity {
    return { appId: null, executable: null, processId: OWN_PROCESS_ID_TOKEN };
}

// Map one raw native window pid (the script `Window.pid` int) to the
// carried v4 processId text in the opaque Id namespace. The native -1 is
// the KWin base-class value inherited by InternalWindows (own internals,
// verified at both pins): it maps to the own token so the core own-process
// exclusion holds. Exact native zero is the no-PID/absent value and maps
// to the window-only absent token, which core treats as known-not-own
// instead of a supported-but-unreadable null. Real positive client PIDs
// ride as decimal Id text. Other negative values, non-integers, and
// unreadables carry null (supported-but-unreadable holds only the
// dependent row, never a fabricated negative). Never substitutes
// appId/resourceClass text.
export function mapNativePid(value: unknown): string | null {
    if (typeof value !== "number" || !Number.isInteger(value)) {
        return null;
    }
    if (value === -1) {
        return OWN_PROCESS_ID_TOKEN;
    }
    if (value === 0) {
        return ABSENT_PROCESS_ID_TOKEN;
    }
    if (value < 0) {
        return null;
    }
    const text = String(value);
    return isOpaqueId(text) ? text : null;
}
