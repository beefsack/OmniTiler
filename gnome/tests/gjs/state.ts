// Shared mutable record for the Node GJS shims. The production bundle
// never sees this file; the test build aliases gi:// and resource://
// specifiers here so enable/disable sequencing can run offline.

export interface FakeSettings {
    get_boolean(key: string): boolean;
    get_string(key: string): string;
    connect(signal: string, callback: (...args: never[]) => void): number;
    disconnect(id: number): void;
}

export interface RecordedWatch {
    id: number;
    name: string;
    appeared: (connection: unknown, name: string, owner: string) => void;
    vanished: (connection: unknown, name: string) => void;
}

export interface RecordedPlannerCall {
    method: string;
    body: string;
    callback: ((connection: unknown, result: unknown) => void) | null;
    completed: boolean;
}

export interface RecordedDbusCall {
    busName: string;
    objectPath: string;
    interfaceName: string;
    methodName: string;
    timeoutMs: number;
    cancellable: { cancelled: boolean } | null;
    callback: ((connection: unknown, res: unknown) => void) | null;
}

export const gjsFake = {
    wayland: true,
    waylandPresent: true,
    settings: null as FakeSettings | null,
    mutterSchemaIds: [] as string[],
    mutterBooleans: new Map<string, boolean>(),
    dbusCalls: [] as RecordedDbusCall[],
    watches: [] as RecordedWatch[],
    watchCounter: 0,
    plannerCalls: [] as RecordedPlannerCall[],
    plannerInFlight: 0,
    maxPlannerInFlight: 0,
    plannerOwner: null as string | null,
    cancellables: [] as Array<{ cancelled: boolean }>,
    uuidCounter: 0,
    reset(): void {
        this.wayland = true;
        this.waylandPresent = true;
        this.settings = null;
        this.mutterSchemaIds = [];
        this.mutterBooleans = new Map<string, boolean>([
            ["workspaces-only-on-primary", false],
            ["dynamic-workspaces", true],
        ]);
        this.dbusCalls = [];
        this.watches = [];
        this.watchCounter = 0;
        this.plannerCalls = [];
        this.plannerInFlight = 0;
        this.maxPlannerInFlight = 0;
        this.plannerOwner = null;
        this.cancellables = [];
        this.uuidCounter = 0;
    },
};
