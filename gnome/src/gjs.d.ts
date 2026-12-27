// GJS declarations owned by the GNOME adapter. Only the surface this
// extension uses is declared; everything here is structural so offline
// Node tests can inject honest fakes with the same shapes. Real Shell
// objects are reached through these interfaces, never through
// third-party type packages.

declare module "gi://Meta" {
    export interface Rectangle {
        x: number;
        y: number;
        width: number;
        height: number;
    }

    export const MaximizeFlags: {
        NONE: number;
        HORIZONTAL: number;
        VERTICAL: number;
        BOTH: number;
    };

    // Meta 51 GIR bitfield (meta-enums.h): none=0, per_window=1,
    // builtin=2, is_reversed=4, non_maskable=8,
    // ignore_autorepeat=16 (1<<4), no_auto_grab=32,
    // custom_trigger=64, trigger_release=128.
    export const KeyBindingFlags: {
        NONE: number;
        PER_WINDOW: number;
        BUILTIN: number;
        IS_REVERSED: number;
        NON_MASKABLE: number;
        IGNORE_AUTOREPEAT: number;
        NO_AUTO_GRAB: number;
        CUSTOM_TRIGGER: number;
        TRIGGER_RELEASE: number;
    };

    // Meta.KeyBindingAction (51 GIR): NONE=0 is the refusal id both
    // grab_accelerator and add_keybinding return.
    export const KeyBindingAction: {
        NONE: number;
    };

    // meta_prefs_get_mouse_button_resize (51 GIR, prefs.h): the
    // configured mouse-button-resize button (2 or 3); button 1 is
    // always a release button beside it.
    export function prefs_get_mouse_button_resize(): number;

    // Meta 51 GIR FrameType enumeration (LAST=7 is a sentinel, not a
    // window kind, so it is not declared).
    export enum FrameType {
        NORMAL = 0,
        DIALOG = 1,
        MODAL_DIALOG = 2,
        UTILITY = 3,
        MENU = 4,
        BORDER = 5,
        ATTACHED = 6,
    }

    // Meta 51 GIR WindowClientType enumeration
    // (meta/window.h META_WINDOW_CLIENT_TYPE_*): WAYLAND=0, X11=1.
    export enum WindowClientType {
        WAYLAND = 0,
        X11 = 1,
    }

    // Meta 51 GIR WindowType enumeration. There is no ATTACHED
    // member (attachment is a FrameType); SPLASHSCREEN is the GIR
    // spelling of the splash member.
    export enum WindowType {
        NORMAL = 0,
        DESKTOP = 1,
        DOCK = 2,
        DIALOG = 3,
        MODAL_DIALOG = 4,
        TOOLBAR = 5,
        MENU = 6,
        UTILITY = 7,
        SPLASHSCREEN = 8,
        DROPDOWN_MENU = 9,
        POPUP_MENU = 10,
        TOOLTIP = 11,
        NOTIFICATION = 12,
        COMBO = 13,
        DND = 14,
        OVERRIDE_OTHER = 15,
    }

    export function is_wayland_compositor(): boolean;

    // MetaLaterType (meta-later.h, 48.0 and 51.1): laters run in
    // enum order in the stage before-update pass, so BEFORE_REDRAW
    // always lands after CALC_SHOWING in the same pass.
    export enum LaterType {
        RESIZE = 0,
        CALC_SHOWING = 1,
        CHECK_FULLSCREEN = 2,
        SYNC_STACK = 3,
        BEFORE_REDRAW = 4,
        IDLE = 5,
    }

    export interface LatersLike {
        add(when: number, callback: () => boolean): number;
        remove(id: number): void;
    }

    export interface CompositorLike {
        get_laters(): LatersLike | null;
    }

    const MetaDefault: {
        is_wayland_compositor: typeof is_wayland_compositor;
        // Meta.Window class (GIR): only its prototype is probed,
        // for the inhibit_mapped trio (visibility.ts); absent on
        // shells without the trio only in the sense that the
        // prototype lacks the methods, never the class itself.
        Window?: { readonly prototype: object };
        WindowType: typeof WindowType;
        WindowClientType: typeof WindowClientType;
        FrameType: typeof FrameType;
        LaterType: typeof LaterType;
        KeyBindingFlags: typeof KeyBindingFlags;
        KeyBindingAction: typeof KeyBindingAction;
        prefs_get_mouse_button_resize: typeof prefs_get_mouse_button_resize;
    };
    export default MetaDefault;

    export enum StackLayer {
        DESKTOP = 0,
        BOTTOM = 1,
        NORMAL = 2,
        TOP = 3,
        DOCK = 4,
        OVERRIDE_REDIRECT = 5,
    }

    export interface WindowActorLike {
        is_destroyed(): boolean;
    }

    export interface WorkspaceLike {
        index(): number;
        get_work_area_for_monitor(which_monitor: number): Rectangle;
        get_work_area_all_monitors(): Rectangle;
        list_windows(): WindowLike[];
        // Meta 51: activate with the display's current-time stamp
        // switches the view to this workspace.
        activate(time: number): void;
        // Optional here: callers probe with typeof (compat.ts) and
        // fall back to activate(time) when absent.
        activate_with_focus?(focusThisWindow: WindowLike, time: number): void;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
    }

    export interface WorkspaceManagerLike {
        get_n_workspaces(): number;
        get_workspace_by_index(index: number): WorkspaceLike | null;
        get_active_workspace(): WorkspaceLike | null;
        get_active_workspace_index(): number;
        // Meta 51 static-roster actuation: append_new_workspace
        // (activate, timestamp) appends a new workspace at the end;
        // remove_workspace (workspace, timestamp) drops the given
        // workspace. Both arguments are required by GI marshaling
        // (verified against shipped extensions on 48-51). Callers
        // probe with typeof (compat.ts); under dynamic-workspaces
        // Mutter owns the roster and the adapter never calls either.
        append_new_workspace?(activate: boolean, timestamp: number): WorkspaceLike | null;
        remove_workspace?(workspace: WorkspaceLike, timestamp: number): void;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
    }

    export interface MonitorLike {
        get_connector(): string;
        get_vendor(): string;
        get_product(): string;
        get_serial(): string;
        get_display_name(): string;
        is_primary(): boolean;
        is_active(): boolean;
    }

    export interface MonitorManagerLike {
        get_monitors(): MonitorLike[];
        get_monitor_for_connector(connector: string): number;
        get_logical_monitors(): unknown[];
        get_backend(): BackendLike;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
    }

    // MetaCursorTracker (meta-cursor-tracker.h, 48-51): the
    // `position-invalidated` signal fires (no args) on every
    // pointer-position invalidation - on 50/51 from
    // meta_backend_update_from_event after stage dispatch, on
    // 48/49 from the display event filter - so it observes
    // motions the earlier FIFO display filter stops from the
    // Wayland surface. The backend exposes it via
    // meta_backend_get_cursor_tracker (transfer none). Optional
    // here: the entry adapter probes with typeof so a missing
    // accessor or signal fails FFC closed instead of throwing.
    export interface CursorTrackerLike {
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
    }

    export interface BackendLike {
        get_monitor_manager(): MonitorManagerLike;
        get_stage(): unknown;
        get_cursor_tracker?(): CursorTrackerLike | null;
    }

    export interface DisplayLike {
        get_workspace_manager(): WorkspaceManagerLike;
        list_all_windows(): WindowLike[];
        get_tab_list(flags: number, workspace: WorkspaceLike | null): WindowLike[];
        get_focus_window(): WindowLike | null;
        // Meta 51 GIR: grab_accelerator(accelerator, flags) returns
        // the action id (NONE=0 on parse failure/conflict);
        // ungrab_accelerator(action_id) returns gboolean. Optional
        // here: the entry adapter probes with typeof so older shells
        // degrade to refused-before-call instead of throwing.
        grab_accelerator?(accelerator: string, flags: number): number;
        ungrab_accelerator?(action: number): boolean;
        get_n_monitors(): number;
        get_monitor_geometry(monitor: number): Rectangle;
        get_monitor_scale(monitor: number): number;
        get_primary_monitor(): number;
        get_current_monitor(): number;
        get_current_time(): number;
        // Optional here: callers probe with typeof (compat.ts) and
        // fail closed when absent.
        unset_input_focus?(time: number): void;
        get_monitor_in_fullscreen(monitor: number): boolean;
        get_compositor?(): CompositorLike | null;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
    }

    export interface WindowLike {
        get_stable_sequence(): number;
        // GJS boxed return: get_frame_rect() returns a Meta.Rectangle,
        // never fills an out-param argument (verified headless Meta 51).
        get_frame_rect(): Rectangle;
        move_resize_frame(user_op: boolean, x: number, y: number, width: number, height: number): void;
        // Modern getter: absent on shells that only expose the
        // legacy frame-type surface, so it stays optional and
        // callers probe with typeof before use.
        get_window_type?(): WindowType;
        get_client_type?(): WindowClientType;
        get_frame_type?(): FrameType;
        // GIR: gboolean get_min_size(gint *width, gint *height) -
        // GJS surfaces the optional out-params after the return
        // value as [ok, w, h]; compat.ts parses defensively.
        get_min_size?(): unknown;
        get_max_size?(): unknown;
        // GIR: void meta_window_client_rect_to_frame_rect with a
        // caller-allocated out rect; GJS takes the client rect as
        // its one argument and returns the frame rect (verified
        // headless on Meta 51.1). compat.ts packs x=y=0 per axis.
        client_rect_to_frame_rect?(client: Rectangle): Rectangle;
        is_hidden(): boolean;
        // Home-workspace membership proof, not a live visibility read.
        showing_on_its_workspace?(): boolean;
        allows_resize(): boolean;
        get_title(): string;
        get_wm_class(): string | null;
        get_sandboxed_app_id(): string | null;
        get_workspace(): WorkspaceLike | null;
        get_monitor(): number;
        // Meta 51 member/view actuation: change_workspace homes the
        // window on the given workspace object; move_to_monitor
        // re-homes it across outputs first. Callers probe with
        // typeof before use (compat.ts) so older shells degrade to
        // refused-before-call instead of throwing at the call site.
        change_workspace?(workspace: WorkspaceLike): void;
        move_to_monitor?(monitor: number): void;
        is_fullscreen(): boolean;
        get_maximize_flags?(): number;
        get_maximized?(): number;
        is_maximized?(): boolean;
        maximized_horizontally: boolean;
        maximized_vertically: boolean;
        minimized: boolean;
        above: boolean;
        skip_taskbar?: boolean;
        get_transient_for(): WindowLike | null;
        // Meta 51 GIR (window.h:231/241): follow the C transient
        // chain to the topmost ancestor, and enumerate every
        // transitive transient via the display roster. Both walk
        // Mutter's own pointers, never the JS getter above.
        // The foreach callback returns false to stop iteration.
        // Callers probe with typeof (compat.ts) so older shells
        // fail closed instead of guessing a grouping.
        find_root_ancestor?(): WindowLike;
        foreach_transient?(func: (window: WindowLike) => boolean): void;
        // GObject property (meta/window.h): true for
        // override-redirect surfaces (menus, popups, docks).
        override_redirect?: boolean;
        // Tiler-owned visibility actuation (Meta 50+ GIR; absent
        // through 49): counted inhibit of the mapped state. Each
        // call stacks one count; is_mapped_inhibited reads only
        // whether any count stands. Callers probe with typeof.
        inhibit_mapped?(): void;
        uninhibit_mapped?(): void;
        is_mapped_inhibited?(): boolean;
        is_on_all_workspaces(): boolean;
        is_always_on_all_workspaces(): boolean;
        is_above(): boolean;
        is_below?(): boolean;
        get_layer(): StackLayer;
        get_pid(): number;
        get_compositor_private(): WindowActorLike | null;
        maximize(flags?: number): void;
        unmaximize(flags?: number): void;
        set_unmaximize_flags?(flags: number): void;
        make_fullscreen(): void;
        unmake_fullscreen(): void;
        stick(): void;
        unstick(): void;
        activate(time: number): void;
        // _NET_WM_USER_TIME readback (meta_window_get_user_time /
        // the user-time GObject property): activation judges read
        // the method first, the property only as a fallback.
        get_user_time?(): number;
        user_time?: number;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
    }
}

declare module "gi://Mtk" {
    export interface Rectangle {
        x: number;
        y: number;
        width: number;
        height: number;
    }

    export const Rectangle: {
        new (params?: { x?: number; y?: number; width?: number; height?: number }): Rectangle;
    };

    const MtkDefault: {
        Rectangle: typeof Rectangle;
    };
    export default MtkDefault;
}

declare module "gi://Clutter" {
    export interface ActorLike {
        is_destroyed(): boolean;
        destroy(): void;
        hide(): void;
        show(): void;
        get_position(): [number, number];
        get_size(): [number, number];
        get_parent(): ActorLike | null;
        // MetaWindowActor only; the input tracker probes with typeof.
        get_meta_window?(): unknown;
    }

    export interface SeatLike {
        warp_pointer(x: number, y: number): void;
        get_pointer(): [number, number];
    }

    export interface BackendLike {
        get_default_seat(): SeatLike;
    }

    export function get_default_backend(): BackendLike;

    // Clutter 51 GIR: PickMode none=0, reactive=1, all=2.
    export const PickMode: {
        NONE: number;
        REACTIVE: number;
        ALL: number;
    };

    // Clutter.FixedLayout (clutter-fixed-layout.c): allocates each
    // child at its fixed position (set via Actor.set_position, which
    // sets fixed-position-set) with its preferred size; width/height
    // properties force min+natural requests, so set_width/set_height
    // pin a child's allocation. Present 48.8-51.2.
    export class FixedLayout {}

    // ClutterEvent accessor surface (methods in GJS).
    export interface ClutterEventLike {
        type(): number;
        get_key_symbol(): number;
        get_button(): number;
        get_coords(): [number, number];
        get_flags(): number;
    }

    // clutter_get_current_event (clutter-event.c): the event
    // currently being dispatched, or null. GNOME 48 Shell dnd.js
    // reads it inside grab-end dispatch; the entry samples it
    // synchronously in the grab-op-end handler.
    export function get_current_event(): ClutterEventLike | null;

    // clutter_stage_get_actor_at_pos(pick_mode, x, y).
    export interface StageLike {
        get_actor_at_pos(mode: number, x: number, y: number): ActorLike | null;
    }

    const ClutterDefault: {
        PickMode: typeof PickMode;
        FixedLayout: typeof FixedLayout;
        get_current_event: typeof get_current_event;
        get_default_backend: typeof get_default_backend;
    };
    export default ClutterDefault;
}

declare module "gi://Shell" {
    import type { WindowLike } from "gi://Meta";

    // Shell.App icon actor surface (shell-app.c
    // shell_app_create_icon_texture): an StIcon at the requested
    // logical size with app "icon" bound to its "gicon"
    // (G_BINDING_SYNC_CREATE), so later app icon changes repaint
    // the actor with no further work. Present 48.8-51.2.
    export interface ShellAppIconActorLike {
        set_position(x: number, y: number): void;
        set_opacity(opacity: number): void;
        set_scale(scaleX: number, scaleY: number): void;
        set_pivot_point(pivotX: number, pivotY: number): void;
        set_reactive(reactive: boolean): void;
        show(): void;
        hide(): void;
        destroy(): void;
    }

    // Shell.App (shell-app.h): `icon` is the GIcon (nullable: a
    // window-backed fake app reports the generic fallback instead,
    // which callers reject via is_window_backed).
    export interface ShellAppLike {
        readonly icon: unknown;
        is_window_backed(): boolean;
        create_icon_texture(size: number): ShellAppIconActorLike;
    }

    // Shell.WindowTracker (shell-window-tracker.h/c):
    // get_window_app resolves a MetaWindow to its ShellApp (null
    // for untracked windows); "tracked-windows-changed" fires on
    // track/untrack and wm-class re-tracks. Present 48.8-51.2.
    export interface ShellWindowTrackerLike {
        get_window_app(win: WindowLike): ShellAppLike | null;
        connect(signal: "tracked-windows-changed", callback: () => void): number;
        disconnect(id: number): void;
    }

    export const WindowTracker: {
        get_default(): ShellWindowTrackerLike | null;
    };
    // ShellActionMode (gnome-shell src/shell-action-modes.h):
    // NONE=0, NORMAL=1<<0, OVERVIEW=1<<1, LOCK_SCREEN=1<<2,
    // UNLOCK_SCREEN=1<<3, LOGIN_SCREEN=1<<4, SYSTEM_MODAL=1<<5,
    // LOOKING_GLASS=1<<6, POPUP=1<<7, ALL=~0. Main.wm.addKeybinding
    // takes this mode; NORMAL is the user-session mode.
    export const ActionMode: {
        NONE: number;
        NORMAL: number;
        OVERVIEW: number;
        LOCK_SCREEN: number;
        UNLOCK_SCREEN: number;
        LOGIN_SCREEN: number;
        SYSTEM_MODAL: number;
        LOOKING_GLASS: number;
        POPUP: number;
        ALL: number;
    };

    const ShellDefault: {
        ActionMode: typeof ActionMode;
        WindowTracker: typeof WindowTracker;
    };
    export default ShellDefault;
}

declare module "gi://Gio" {
    export interface SettingsLike {
        get_boolean(key: string): boolean;
        get_int(key: string): number;
        get_double(key: string): number;
        get_string(key: string): string;
        get_strv(key: string): string[];
        set_boolean(key: string, value: boolean): void;
        is_writable(key: string): boolean;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
    }

    export interface CancellableLike {
        cancel(): void;
        is_cancelled(): boolean;
    }

    export interface DBusProxyLike {
        [method: string]: unknown;
    }

    export const DBusProxy: {
        new (params: {
            g_connection: unknown;
            g_interface_name: string;
            g_object_path: string;
            g_name_owner?: string;
        }): DBusProxyLike;
    };

    export interface DBusConnectionLike {
        call(
            bus_name: string,
            object_path: string,
            interface_name: string,
            method_name: string,
            parameters: unknown,
            reply_type: unknown,
            flags: number,
            timeout_msec: number,
            cancellable: CancellableLike | null,
            callback: ((connection: unknown, res: unknown) => void) | null,
            ...user_data: unknown[]
        ): void;
        call_finish(res: unknown): unknown;
        signal_subscribe?(
            sender: string,
            interfaceName: string,
            memberName: string,
            objectPath: string,
            arg0: string | null,
            flags: number,
            callback: (
                connection: unknown,
                senderName: string,
                objectPath: string,
                interfaceName: string,
                memberName: string,
                parameters: unknown,
            ) => void,
        ): number;
        signal_unsubscribe?(subscriptionId: number): void;
    }

    export const DBus: {
        session: DBusConnectionLike;
        watch_name(
            bus_type: number,
            name: string,
            appeared: (connection: unknown, name: string, owner: string) => void,
            vanished: (connection: unknown, name: string) => void,
        ): number;
        unwatch_name(id: number): void;
    };

    export const BusType: { SESSION: number; SYSTEM: number };
    export const DBusCallFlags: { NONE: number; NO_AUTO_START: number };
    export function bus_get_sync(busType: number, cancellable: unknown): unknown;
    export function bus_get(
        busType: number,
        cancellable: CancellableLike | null,
        callback: (sourceObject: unknown, res: unknown) => void,
    ): void;
    export function bus_get_finish(res: unknown): DBusConnectionLike;
    export const Variant: {
        new (type: string, value: unknown): unknown;
        parse(
            type: string | null,
            text: string,
            trusted: boolean,
            user_data?: unknown,
        ): unknown;
    };

    export const Settings: {
        new (params: { schema_id: string } | { settings_schema: SettingsSchemaLike }): SettingsLike;
    };

    // Schema presence probe: looking a schema up here is the
    // safe way to learn it exists (and whether it holds a key)
    // before constructing Gio.Settings or reading a key, since
    // construction/reads against a missing schema or key can
    // emit uncapturable GLib criticals instead of throwing.
    export interface SettingsSchemaLike {
        has_key(key: string): boolean;
    }

    export interface SettingsSchemaSourceLike {
        lookup(schema_id: string, recursive: boolean): SettingsSchemaLike | null;
    }

    export const SettingsSchemaSource: {
        get_default(): SettingsSchemaSourceLike | null;
    };
    // --- pager additions (delimited) ---
    export interface AppInfoLike {
        launch(uris: string[], context: unknown): boolean;
    }

    export interface DesktopAppInfoLike {
        new: (id: string) => AppInfoLike | null;
    }

    export const DesktopAppInfo: DesktopAppInfoLike;

    export class AppLaunchContext {}
    // --- end pager additions ---

    // --- prefs/pager icon additions (delimited) ---
    export interface FileLike {
        get_path(): string | null;
    }

    export const File: {
        new_for_path(path: string): FileLike;
    };

    export class FileIcon {
        constructor(params: { file: FileLike });
    }
    // --- end prefs/pager icon additions ---

    export class Cancellable {
        cancel(): void;
        is_cancelled(): boolean;
    }

    export function bus_watch_name(
        busType: number,
        name: string,
        flags: number,
        appearedCallback: (connection: unknown, name: string, owner: string) => void,
        vanishedCallback: (connection: unknown, name: string) => void,
    ): number;
    export function bus_unwatch_name(id: number): void;
    export const BusNameWatcherFlags: { NONE: number; ALLOW_REPLACEMENT: number; REPLACE: number };
    export function bus_watch_name_on_connection(
        connection: DBusConnectionLike,
        name: string,
        flags: number,
        appearedCallback: (connection: unknown, name: string, owner: string) => void,
        vanishedCallback: (connection: unknown, name: string) => void,
    ): number;

    const GioDefault: {
        BusType: typeof BusType;
        DBusCallFlags: typeof DBusCallFlags;
        DBus: typeof DBus;
        Cancellable: typeof Cancellable;
        Settings: typeof Settings;
        SettingsSchemaSource: typeof SettingsSchemaSource;
        DesktopAppInfo: DesktopAppInfoLike;
        AppLaunchContext: typeof AppLaunchContext;
        File: typeof File;
        FileIcon: typeof FileIcon;
        bus_watch_name: typeof bus_watch_name;
        bus_unwatch_name: typeof bus_unwatch_name;
        BusNameWatcherFlags: typeof BusNameWatcherFlags;
        bus_watch_name_on_connection: typeof bus_watch_name_on_connection;
        bus_get: typeof bus_get;
        bus_get_finish: typeof bus_get_finish;
    };
    export default GioDefault;
}

declare module "gi://GioUnix" {
    import type { DesktopAppInfoLike } from "gi://Gio";

    export const DesktopAppInfo: DesktopAppInfoLike;

    const GioUnixDefault: {
        DesktopAppInfo: DesktopAppInfoLike;
    };
    export default GioUnixDefault;
}

declare module "gi://GLib" {
    export function source_remove(id: number): void;
    export function getenv(key: string): string | null;
    export function uuid_string_random(): string;
    // G_PRIORITY_DEFAULT=0, G_PRIORITY_DEFAULT_IDLE=200. Mutter's
    // prefs reload queues at DEFAULT_IDLE+10, so rebind idles run
    // at 210 (after that reload).
    export const PRIORITY_DEFAULT: number;
    export const PRIORITY_DEFAULT_IDLE: number;
    export function timeout_add(priority: number, interval: number, callback: () => boolean): number;
    export function idle_add(priority: number, callback: () => boolean): number;
    // CLOCK_MONOTONIC microseconds: the same clock Mutter's
    // Wayland current-time roundtrip returns in milliseconds.
    export function get_monotonic_time(): number;
    export const VariantType: {
        new (type_string: string): unknown;
    };
    export class Variant {
        constructor(type: string, value: unknown);
        readonly deep: boolean;
        unpack(): unknown;
        deep_unpack(): unknown;
        get_string(): string;
    }

    const GlibDefault: {
        Variant: typeof Variant;
        getenv: typeof getenv;
        uuid_string_random: typeof uuid_string_random;
        source_remove: typeof source_remove;
        PRIORITY_DEFAULT: typeof PRIORITY_DEFAULT;
        PRIORITY_DEFAULT_IDLE: typeof PRIORITY_DEFAULT_IDLE;
        timeout_add: typeof timeout_add;
        idle_add: typeof idle_add;
        get_monotonic_time: typeof get_monotonic_time;
    };
    export default GlibDefault;
}

declare module "resource:///org/gnome/shell/ui/main.js" {
    import type { BackendLike, DisplayLike, WindowLike, WorkspaceManagerLike } from "gi://Meta";

    export interface GlobalLike {
        display: DisplayLike;
        backend: BackendLike;
        workspace_manager: WorkspaceManagerLike;
        stage: {
            set_cursor_type?(cursor: number): void;
        };
        window_group: unknown;
        get_pointer(): [number, number];
    }

    export const overview: {
        visible: boolean;
        connect(signal: string, callback: () => void): number;
        disconnect(id: number): void;
    };
    export const layoutManager: {
        monitors: ReadonlyArray<unknown>;
        primaryMonitor?: unknown;
    };
    // --- pager additions (delimited) ---
    export interface PanelActorLike {
        visible: boolean;
        show(): void;
        hide(): void;
    }
    export interface PanelLike {
        addToStatusArea(role: string, indicator: unknown, position?: number, box?: string): unknown;
        statusArea: Record<string, unknown>;
    }
    export const panel: PanelLike;
    // --- end pager additions ---
    export function get_window_actors(): Array<{ get_meta_window(): WindowLike }>;
    // Main.wm (windowManager.js): addKeybinding delegates to
    // Meta.Display.add_keybinding and returns its action id
    // (Meta.KeyBindingAction.NONE on refusal); the action mode is
    // Shell.ActionMode. removeKeybinding drops the name.
    export const wm: {
        addKeybinding(
            name: string,
            settings: unknown,
            flags: number,
            actionMode: number,
            handler: (...args: readonly unknown[]) => void,
        ): number;
        removeKeybinding(name: string): void;
    };
    // sessionMode.js: the live mode object (isLocked false in the
    // 'user' mode, true in 'unlock-dialog'; isGreeter in 'gdm').
    // Null only before Shell init completes.
    export interface SessionModePanelLike {
        left: readonly string[];
        center: readonly string[];
        right: readonly string[];
    }
    // SessionMode extends misc/signals EventEmitter (not GObject):
    // connect/disconnect by handler id, `updated` emitted by _sync
    // after the mode properties (panel included) are replaced.
    export interface SessionModeLike {
        isLocked: boolean;
        isGreeter: boolean;
        currentMode: string;
        hasOverview: boolean;
        panel: SessionModePanelLike;
        connect(signal: "updated", callback: () => void): number;
        disconnect(id: number): void;
    }
    export const sessionMode: SessionModeLike | null;
}

declare module "resource:///org/gnome/shell/extensions/extension.js" {
    import type { SettingsLike } from "gi://Gio";

    export class Extension {
        // Extension directory as a Gio.File; prefs.js and the
        // pager's bundled icons resolve paths from it.
        readonly dir: { get_path(): string | null };
        getSettings(schemaId?: string): SettingsLike;
        enable(): void;
        disable(): void;
    }
}

// --- pager additions (delimited): St widget surface ---
declare module "gi://St" {
    // ClutterActor surface the pager strip drives on its own
    // actors: fixed-position placement inside a FixedLayout
    // container (set_position sets the fixed position), child
    // add/remove for sibling paint order, and mapped/visibility
    // reads. All public methods, present 48.8-51.2.
    export interface StWidgetLike {
        add_child(child: unknown): void;
        remove_child(child: unknown): void;
        insert_child_above(child: unknown, sibling: unknown): void;
        set_child_above_sibling(child: unknown, sibling: unknown): void;
        destroy(): void;
        set_position(x: number, y: number): void;
        set_width(width: number): void;
        set_height(height: number): void;
        set_size(width: number, height: number): void;
        set_reactive(reactive: boolean): void;
        set_style(style: string | null): void;
        show(): void;
        hide(): void;
        readonly visible: boolean;
        readonly mapped: boolean;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
        transform_stage_point(x: number, y: number): [boolean, number, number];
    }

    export interface StBoxLayoutLike extends StWidgetLike {}

    // St.Bin: one-child container whose BinLayout centres the
    // child (st-bin.c class-init sets the BinLayout type; for a
    // non-expanding child without a fixed position BinLayout
    // centres it, clutter-bin-layout.c allocate).
    export interface StBinLike extends StWidgetLike {}

    export interface StIconLike {
        destroy(): void;
        set_opacity(opacity: number): void;
        set_scale(scaleX: number, scaleY: number): void;
        set_pivot_point(pivotX: number, pivotY: number): void;
        set_reactive(reactive: boolean): void;
        show(): void;
        hide(): void;
    }

    export interface StLabelLike {
        text: string;
        set_style(style: string | null): void;
        destroy(): void;
    }

    export const BoxLayout: {
        new (params?: Record<string, unknown>): StBoxLayoutLike;
    };
    export const Bin: {
        new (params?: Record<string, unknown>): StBinLike;
    };
    export const Icon: {
        new (params?: Record<string, unknown>): StIconLike;
    };
    export const Label: {
        new (params?: Record<string, unknown>): StLabelLike;
    };
    export const Widget: {
        new (params?: Record<string, unknown>): StWidgetLike;
    };

    // --- pager strip additions (delimited): DrawingArea surface ---
    import type { ClutterEventLike } from "gi://Clutter";

    // Native Clutter.Color channels (GNOME 48 environment.js).
    export interface CairoColorLike {
        red: number;
        green: number;
        blue: number;
        alpha: number;
    }

    export interface StThemeNodeLike {
        lookup_color(property: string, inherit: boolean): [boolean, CairoColorLike];
        get_foreground_color(): CairoColorLike | null;
    }

    // GJS Cairo `cairo_text_extents` result (modules/
    // cairo-context.cpp `textExtents`): a plain object carrying
    // every bearing/advance field, not width alone.
    export interface CairoTextExtentsLike {
        readonly xBearing: number;
        readonly yBearing: number;
        readonly width: number;
        readonly height: number;
        readonly xAdvance: number;
        readonly yAdvance: number;
    }

    // GJS Cairo context surface (modules/cairo-context.cpp):
    // cairo_new_path is `newPath`; the context is disposed with
    // `$dispose()`. `selectFontFace` takes the cairo toy-API
    // integer slant (0 normal) and weight (0 normal, 1 bold).
    export interface CairoContextLike {
        save(): void;
        restore(): void;
        translate(x: number, y: number): void;
        setSourceRGBA(red: number, green: number, blue: number, alpha: number): void;
        rectangle(x: number, y: number, width: number, height: number): void;
        arc(x: number, y: number, radius: number, startAngle: number, endAngle: number): void;
        fill(): void;
        setLineWidth(width: number): void;
        newPath(): void;
        moveTo(x: number, y: number): void;
        lineTo(x: number, y: number): void;
        stroke(): void;
        setFontSize(size: number): void;
        selectFontFace(family: string, slant: number, weight: number): void;
        textExtents(text: string): CairoTextExtentsLike;
        showText(text: string): void;
        $dispose(): void;
    }

    // St.DrawingArea (st-drawing-area.c): the repaint signal
    // carries only the actor; the context and surface size are
    // pulled with get_context()/get_surface_size(). Actor shape
    // is the native Clutter surface: mapped property, set_width,
    // transform_stage_point returning [ok, x, y].
    export interface DrawingAreaLike extends StWidgetLike {
        connect(signal: "repaint", callback: (area: DrawingAreaLike) => void): number;
        connect(signal: "button-press-event", callback: (area: DrawingAreaLike, event: ClutterEventLike) => boolean): number;
        connect(signal: "notify::mapped", callback: (area: DrawingAreaLike) => void): number;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
        get_context(): CairoContextLike;
        get_surface_size(): [number, number];
        queue_repaint(): void;
        mapped: boolean;
        set_width(width: number): void;
        set_style(style: string | null): void;
        transform_stage_point(x: number, y: number): [boolean, number, number];
        get_theme_node(): StThemeNodeLike;
    }

    export const DrawingArea: {
        new (params?: Record<string, unknown>): DrawingAreaLike;
    };
    // --- end pager strip additions ---

    const StDefault: {
        BoxLayout: typeof BoxLayout;
        Bin: typeof Bin;
        Icon: typeof Icon;
        Label: typeof Label;
        Widget: typeof Widget;
        DrawingArea: typeof DrawingArea;
    };
    export default StDefault;
}

declare module "resource:///org/gnome/shell/ui/popupMenu.js" {
    import type { StLabelLike } from "gi://St";

    export interface PopupMenuItemLabelActorLike {
        set_style?(style: string | null): void;
    }

    export interface PopupMenuItemLike {
        label: StLabelLike | null;
        label_actor: PopupMenuItemLabelActorLike | null;
        setOrnament(ornament: number): void;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
        destroy(): void;
    }

    export interface PopupSeparatorMenuItemLike {
        destroy(): void;
    }

    export interface PopupSubMenuMenuItemLike {
        label: StLabelLike | null;
        menu: PopupMenuLike;
        setOrnament(ornament: number): void;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
        destroy(): void;
    }

    export interface PopupMenuLike {
        // PopupMenuBase state (GNOME 48+ popupMenu.js): false at
        // construction, set true inside open() before
        // 'open-state-changed' fires synchronously.
        isOpen: boolean;
        addMenuItem(item: PopupMenuItemLike | PopupSeparatorMenuItemLike | PopupSubMenuMenuItemLike, position?: number): void;
        removeAll(): void;
        destroy(): void;
        connect(signal: "open-state-changed", callback: (menu: PopupMenuLike, open: boolean) => void): number;
        disconnect(id: number): void;
    }

    export const PopupMenuItem: {
        new (text: string, params?: Record<string, unknown>): PopupMenuItemLike;
    };
    export const PopupSeparatorMenuItem: {
        new (text?: string): PopupSeparatorMenuItemLike;
    };
    export const PopupSubMenuMenuItem: {
        new (text: string, params?: Record<string, unknown>): PopupSubMenuMenuItemLike;
    };
    // popupMenu.js Ornament values (NONE=0, DOT=1, CHECK=2, HIDDEN=3, NO_DOT=4).
    export const Ornament: {
        NONE: number;
        DOT: number;
        CHECK: number;
        HIDDEN: number;
        NO_DOT: number;
    };
}

declare module "resource:///org/gnome/shell/ui/panelMenu.js" {
    import type { PopupMenuLike } from "resource:///org/gnome/shell/ui/popupMenu.js";
    import type { PanelActorLike } from "resource:///org/gnome/shell/ui/main.js";

    export type MainPanelContainerLike = PanelActorLike;

    export interface PanelButtonLike {
        menu: PopupMenuLike | null;
        // St.Widget hover tracking (Shell's Button constructor
        // enables it): while true, pointer entry adds the CSS
        // `:hover` pseudo-class the shell theme paints.
        track_hover: boolean;
        // ButtonBox container (St.Bin holding this button): the
        // actor Shell adds to the panel box, padding included.
        container: MainPanelContainerLike;
        add_child(child: unknown): void;
        destroy(): void;
        get_parent(): { remove_child(child: unknown): void } | null;
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
    }

    export const Button: {
        new (menuAlignment: number, nameText: string, dontCreateMenu?: boolean): PanelButtonLike;
    };
}
// --- end pager additions ---
