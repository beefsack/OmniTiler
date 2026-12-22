import { gjsFake } from "./state";

// Values verified against the Clutter 51 GIR (PickMode) and the
// clutter-event.c surface the production entry uses. There is
// no event-filter fake: the FFC lane no longer installs a
// Clutter filter (position-invalidated covers the crossings a
// FIFO filter can never see), and no other lane filters.
const PickMode = { NONE: 0, REACTIVE: 1, ALL: 2 } as const;

const ClutterDefault: Record<string, unknown> = {
    PickMode,
    get_current_event(): unknown {
        return gjsFake.currentEvent;
    },
    get_default_backend(): unknown {
        return { get_default_seat: () => ({ warp_pointer: () => undefined, get_pointer: () => [0, 0] }) };
    },
};

export default ClutterDefault;
