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

const MetaDefault = {
    // Meta 51 leaves the predicate explicitly undefined at runtime;
    // the getter lets tests model present/absent per case.
    get is_wayland_compositor(): (() => boolean) | undefined {
        return gjsFake.waylandPresent ? (): boolean => gjsFake.wayland : undefined;
    },
    WindowType,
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
};

export default MetaDefault;
