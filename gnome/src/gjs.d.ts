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

    const MetaDefault: {
        is_wayland_compositor: typeof is_wayland_compositor;
        WindowType: typeof WindowType;
        FrameType: typeof FrameType;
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
        connect(signal: string, callback: (...args: never[]) => void): number;
        disconnect(id: number): void;
    }

    export interface WorkspaceManagerLike {
        get_n_workspaces(): number;
        get_workspace_by_index(index: number): WorkspaceLike | null;
        get_workspaces(): WorkspaceLike[];
        get_active_workspace(): WorkspaceLike | null;
        get_active_workspace_index(): number;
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

    export interface BackendLike {
        get_monitor_manager(): MonitorManagerLike;
        get_stage(): unknown;
    }

    export interface DisplayLike {
        get_workspace_manager(): WorkspaceManagerLike;
        list_all_windows(): WindowLike[];
        get_tab_list(flags: number, workspace: WorkspaceLike | null): WindowLike[];
        get_focus_window(): WindowLike | null;
        get_n_monitors(): number;
        get_monitor_geometry(monitor: number): Rectangle;
        get_monitor_scale(monitor: number): number;
        get_primary_monitor(): number;
        get_current_monitor(): number;
        get_current_time(): number;
        get_monitor_in_fullscreen(monitor: number): boolean;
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
        allows_resize(): boolean;
        get_title(): string;
        get_wm_class(): string | null;
        get_sandboxed_app_id(): string | null;
        get_workspace(): WorkspaceLike | null;
        get_monitor(): number;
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
    }

    export interface SeatLike {
        warp_pointer(x: number, y: number): void;
        get_pointer(): [number, number];
    }

    export interface BackendLike {
        get_default_seat(): SeatLike;
    }

    export function get_default_backend(): BackendLike;
}

declare module "gi://Gio" {
    export interface SettingsLike {
        get_boolean(key: string): boolean;
        get_string(key: string): string;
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

    export const BusType: { SESSION: number };
    export const DBusCallFlags: { NONE: number; NO_AUTO_START: number };
    export function bus_get_sync(busType: number, cancellable: unknown): unknown;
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
        new (params: { schema_id: string }): SettingsLike;
    };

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

    const GioDefault: {
        BusType: typeof BusType;
        DBusCallFlags: typeof DBusCallFlags;
        DBus: typeof DBus;
        Cancellable: typeof Cancellable;
        Settings: typeof Settings;
        bus_watch_name: typeof bus_watch_name;
        bus_unwatch_name: typeof bus_unwatch_name;
    };
    export default GioDefault;
}

declare module "gi://GLib" {
    export function source_remove(id: number): void;
    export function uuid_string_random(): string;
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
        uuid_string_random: typeof uuid_string_random;
        source_remove: typeof source_remove;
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
    export function get_window_actors(): Array<{ get_meta_window(): WindowLike }>;
}

declare module "resource:///org/gnome/shell/extensions/extension.js" {
    import type { SettingsLike } from "gi://Gio";

    export class Extension {
        getSettings(schemaId?: string): SettingsLike;
        enable(): void;
        disable(): void;
    }

    export default Extension;
}
