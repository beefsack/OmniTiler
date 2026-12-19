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
    SPLASH: 8,
    ATTACHED: 9,
} as const;

const MetaDefault = {
    // Meta 51 leaves the predicate explicitly undefined at runtime;
    // the getter lets tests model present/absent per case.
    get is_wayland_compositor(): (() => boolean) | undefined {
        return gjsFake.waylandPresent ? (): boolean => gjsFake.wayland : undefined;
    },
    WindowType,
};

export default MetaDefault;
