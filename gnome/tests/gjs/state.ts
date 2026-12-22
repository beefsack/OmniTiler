// Shared mutable record for the Node GJS shims. The production bundle
// never sees this file; the test build aliases gi:// and resource://
// specifiers here so enable/disable sequencing can run offline.

export interface FakeSettings {
    get_boolean(key: string): boolean;
    get_int(key: string): number;
    get_double(key: string): number;
    get_string(key: string): string;
    get_strv(key: string): string[];
    connect(signal: string, callback: (...args: never[]) => void): number;
    disconnect(id: number): void;
}

export interface RecordedGlue {
    id: number;
    kind: "idle" | "timeout";
    priority: number;
    interval: number;
    callback: () => boolean;
}

export interface RecordedPauseSub {
    id: number;
    sender: string;
    callback: (
        connection: unknown,
        senderName: string,
        objectPath: string,
        interfaceName: string,
        memberName: string,
        parameters: unknown,
    ) => void;
}

export interface RecordedWmBinding {
    flags: number;
    modes: number;
    handler: (...args: readonly unknown[]) => void;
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

export interface RecordedLogindSub {
    id: number;
    sender: string;
    interfaceName: string;
    memberName: string;
    objectPath: string;
    callback: (
        connection: unknown,
        senderName: string,
        objectPath: string,
        interfaceName: string,
        memberName: string,
        parameters: unknown,
    ) => void;
}

export interface RecordedLogindWatch {
    id: number;
    name: string;
    appeared: (connection: unknown, name: string, owner: string) => void;
    vanished: (connection: unknown, name: string) => void;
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
    interfaceAccentToken: "blue" as string,
    interfaceSettingsSignals: new Map<number, string>(),
    // SettingsSchemaSource probe verdict for the interface
    // schema: present / absent schema / missing accent key /
    // probe API unavailable (get_default null).
    interfaceSchemaProbe: "present" as "present" | "absent" | "nokey" | "unavailable",
    mutterBooleans: new Map<string, boolean>(),
    // When true, Mutter-schema boolean reads throw (unreadable
    // settings): the M1 withhold-authority path.
    mutterBooleansThrow: false,
    dbusCalls: [] as RecordedDbusCall[],
    // Async system-bus acquisitions + owned logind signal
    // subscriptions recorded through the fake Gio surface.
    logindBusGets: [] as Array<{ busType: number; cancellable: { cancelled: boolean } | null }>,
    logindSubs: [] as RecordedLogindSub[],
    // Current unique logind owner on the fake system bus (the
    // ":1.x" a real Gio signal callback would report), plus the
    // bus_watch_name_on_connection registrations against it.
    logindOwner: ":1.7" as string | null,
    logindWatches: [] as RecordedLogindWatch[],
    watches: [] as RecordedWatch[],
    watchCounter: 0,
    plannerCalls: [] as RecordedPlannerCall[],
    plannerInFlight: 0,
    maxPlannerInFlight: 0,
    plannerOwner: null as string | null,
    cancellables: [] as Array<{ cancelled: boolean }>,
    uuidCounter: 0,
    // Clutter fake: the event get_current_event() returns and the
    // installed Event filters (id -> callback).
    currentEvent: null as unknown,
    clutterFilters: new Map<number, (event: unknown, actor: unknown) => number>(),
    clutterFilterCounter: 0,
    clutterRemovedFilters: [] as number[],
    // GLib fake: queued one-shot idle/timeout sources.
    glueQueue: [] as RecordedGlue[],
    glueCounter: 0,
    // Main.wm fake recordings.
    wmBindings: new Map<string, RecordedWmBinding>(),
    wmAddLog: [] as string[],
    wmRemoveLog: [] as string[],
    wmNoneTokens: new Set<string>(),
    // Meta fake: prefs_get_mouse_button_resize() answer.
    mouseButtonResize: 2,
    // Pager fake (panelMenu/popupMenu/St shims): surface visibility
    // plus recorded panel/menu interactions for the pager tests.
    pagerSurfacePresent: false,
    pagerPanelAdds: [] as Array<{ role: string; position: number | undefined; box: string | undefined }>,
    pagerPanelRemoves: [] as string[],
    pagerButtonsCreated: 0,
    pagerSettingsDesktop: null as string | null,
    pagerSettingsUnixDesktop: null as string | null,
    // When false the GioUnix fake exposes no DesktopAppInfo
    // member: the launcher must then fall back to Gio instead of
    // resolving null.
    pagerSettingsUnixMember: true,
    // When true the GioUnix DesktopAppInfo.new lookup throws: the
    // launcher must resolve unavailable without probing Gio.
    pagerSettingsUnixThrows: false,
    pagerSettingsLaunchResult: true,
    // When true the fake AppInfo.launch records nothing and
    // throws, exercising the launcher's failed-launch path.
    pagerSettingsLaunchThrows: false,
    prefsSettingValues: new Map<string, boolean | number>(),
    pagerSettingsProbes: [] as string[],
    pagerSettingsLaunches: [] as Array<{ id: string; uris: string[] }>,
    reset(): void {
        this.wayland = true;
        this.waylandPresent = true;
        this.settings = null;
        this.mutterSchemaIds = [];
        this.interfaceAccentToken = "blue";
        this.interfaceSettingsSignals.clear();
        this.interfaceSchemaProbe = "present";
        this.mutterBooleans = new Map<string, boolean>([
            ["workspaces-only-on-primary", false],
            ["dynamic-workspaces", true],
        ]);
        this.mutterBooleansThrow = false;
        this.dbusCalls = [];
        this.logindBusGets = [];
        this.logindSubs = [];
        this.logindOwner = ":1.7";
        this.logindWatches = [];
        this.watches = [];
        this.watchCounter = 0;
        this.plannerCalls = [];
        this.plannerInFlight = 0;
        this.maxPlannerInFlight = 0;
        this.plannerOwner = null;
        this.cancellables = [];
        this.uuidCounter = 0;
        this.currentEvent = null;
        this.clutterFilters = new Map();
        this.clutterFilterCounter = 0;
        this.clutterRemovedFilters = [];
        this.glueQueue = [];
        this.glueCounter = 0;
        this.wmBindings = new Map();
        this.wmAddLog = [];
        this.wmRemoveLog = [];
        this.wmNoneTokens = new Set();
        this.mouseButtonResize = 2;
        this.pagerSurfacePresent = false;
        this.pagerPanelAdds = [];
        this.pagerPanelRemoves = [];
        this.pagerButtonsCreated = 0;
        this.pagerSettingsDesktop = null;
        this.pagerSettingsUnixDesktop = null;
        this.pagerSettingsUnixMember = true;
        this.pagerSettingsUnixThrows = false;
        this.pagerSettingsLaunchResult = true;
        this.pagerSettingsLaunchThrows = false;
        this.prefsSettingValues = new Map<string, boolean | number>();
        this.pagerSettingsProbes = [];
        this.pagerSettingsLaunches = [];
    },
};
