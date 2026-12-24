import { gjsFake } from "./state";

// Values verified against installed Meta 51 introspection.
const WindowType = {
    NORMAL: 0,
    DESKTOP: 1,
    DOCK: 2,
    DIALOG: 3,
    MODAL_DIALOG: 4,
    TOOLBAR: 5,
    MENU: 6,
    UTILITY: 7,
    SPLASHSCREEN: 8,
    DROPDOWN_MENU: 9,
    POPUP_MENU: 10,
    TOOLTIP: 11,
    NOTIFICATION: 12,
    COMBO: 13,
    DND: 14,
    OVERRIDE_OTHER: 15,
} as const;

// MetaWindowClientType (meta/window.h): WAYLAND=0, X11=1.
const WindowClientType = {
    WAYLAND: 0,
    X11: 1,
} as const;

// Meta.Window class stub: only the prototype trio is probed
// (visibility availability); the methods ride the prototype so
// hasFunction probes answer exactly like a 50+ shell. They are
// never invoked through the class.
class Window {
    inhibit_mapped(): void { /* probe-only stub */ }
    uninhibit_mapped(): void { /* probe-only stub */ }
    is_mapped_inhibited(): boolean { return false; }
}

const MetaDefault = {
    Window,
    // Meta 51 leaves the predicate explicitly undefined at runtime;
    // the getter lets tests model present/absent per case.
    get is_wayland_compositor(): (() => boolean) | undefined {
        return gjsFake.waylandPresent ? (): boolean => gjsFake.wayland : undefined;
    },
    WindowType,
    WindowClientType,
    // MetaLaterType (meta-later.h, 48.0 and 51.1): laters run in
    // enum order inside the stage before-update pass.
    LaterType: {
        RESIZE: 0,
        CALC_SHOWING: 1,
        CHECK_FULLSCREEN: 2,
        SYNC_STACK: 3,
        BEFORE_REDRAW: 4,
        IDLE: 5,
    },
    FrameType: {
        NORMAL: 0,
        DIALOG: 1,
        MODAL_DIALOG: 2,
        UTILITY: 3,
        MENU: 4,
        BORDER: 5,
        ATTACHED: 6,
        LAST: 7,
    },
    // Meta 51 GIR bitfield values (none=0 ... ignore_autorepeat=16).
    KeyBindingFlags: {
        NONE: 0,
        PER_WINDOW: 1,
        BUILTIN: 2,
        IS_REVERSED: 4,
        NON_MASKABLE: 8,
        IGNORE_AUTOREPEAT: 16,
        NO_AUTO_GRAB: 32,
        CUSTOM_TRIGGER: 64,
        TRIGGER_RELEASE: 128,
    },
    KeyBindingAction: { NONE: 0 },
    prefs_get_mouse_button_resize(): number {
        return gjsFake.mouseButtonResize;
    },
};

export default MetaDefault;
