interface Handler {
    id: number;
    signal: string;
    callback: () => void;
}

const handlers: Handler[] = [];
let nextId = 1;

function connect(signal: string, callback: () => void): number {
    const id = nextId;
    nextId += 1;
    handlers.push({ id, signal, callback });
    return id;
}

function disconnect(id: number): void {
    const at = handlers.findIndex((h) => h.id === id);
    if (at >= 0) {
        handlers.splice(at, 1);
    }
}

export const overview = {
    visible: false,
    connect,
    disconnect,
};

export const layoutManager = {
    monitors: [] as ReadonlyArray<unknown>,
};

export function __handlerCount(): number {
    return handlers.length;
}

export function __resetMain(): void {
    handlers.length = 0;
    overview.visible = false;
    layoutManager.monitors = [];
}
