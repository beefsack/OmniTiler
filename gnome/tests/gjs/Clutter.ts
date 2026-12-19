import { gjsFake } from "./state";

// Values verified against the Clutter 51 GIR (PickMode) and the
// clutter-event.c surface the production entry uses.
const PickMode = { NONE: 0, REACTIVE: 1, ALL: 2 } as const;

type FilterFunc = (event: unknown, actor: unknown) => number;

const Event = {
    add_filter(_stage: unknown, func: FilterFunc): number {
        gjsFake.clutterFilterCounter += 1;
        const id = gjsFake.clutterFilterCounter;
        gjsFake.clutterFilters.set(id, func);
        return id;
    },
    remove_filter(id: number): void {
        gjsFake.clutterRemovedFilters.push(id);
        gjsFake.clutterFilters.delete(id);
    },
};

export function __fireClutterFilter(event: unknown, actor: unknown): number {
    let result = 0;
    for (const func of [...gjsFake.clutterFilters.values()]) {
        result = func(event, actor);
    }
    return result;
}

export function __clutterFilterCount(): number {
    return gjsFake.clutterFilters.size;
}

const ClutterDefault: Record<string, unknown> = {
    PickMode,
    Event,
    get_current_event(): unknown {
        return gjsFake.currentEvent;
    },
    get_default_backend(): unknown {
        return { get_default_seat: () => ({ warp_pointer: () => undefined, get_pointer: () => [0, 0] }) };
    },
};

export default ClutterDefault;
