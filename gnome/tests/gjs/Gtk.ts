// Offline Gtk fake for prefs.js: Button (label/sensitive/clicked)
// and Image (file/icon construction, pixel size) only.

export class Button {
    static instances: Button[] = [];

    label = "";
    sensitive = true;
    private readonly handlers = new Map<string, Array<(...args: never[]) => void>>();
    private nextHandlerId = 1;

    constructor(params: Record<string, unknown> = {}) {
        if (typeof params["label"] === "string") {
            this.label = params["label"];
        }
        if (typeof params["sensitive"] === "boolean") {
            this.sensitive = params["sensitive"];
        }
        Button.instances.push(this);
    }

    connect(signal: string, callback: (...args: never[]) => void): number {
        const id = this.nextHandlerId;
        this.nextHandlerId += 1;
        void id;
        const list = this.handlers.get(signal) ?? [];
        list.push(callback);
        this.handlers.set(signal, list);
        return id;
    }

    __fireClicked(): void {
        for (const cb of [...(this.handlers.get("clicked") ?? [])]) {
            cb();
        }
    }
}

export class Image {
    static instances: Image[] = [];

    filePath: string | null = null;
    iconName: string | null = null;
    pixelSize: number | null = null;

    constructor() {
        Image.instances.push(this);
    }

    static new_from_file(path: string): Image {
        const image = new Image();
        image.filePath = path;
        return image;
    }

    static new_from_icon_name(name: string): Image {
        const image = new Image();
        image.iconName = name;
        return image;
    }

    set_pixel_size(size: number): void {
        this.pixelSize = size;
    }
}

export function __resetGtkShim(): void {
    Button.instances = [];
    Image.instances = [];
}

const GtkDefault = { Button, Image };

export default GtkDefault;
