// Offline ExtensionPreferences fake for prefs.js: a fixed
// extension dir and a settings object over gjsFake values whose
// changed::key handlers tests can fire via __firePrefsChanged.
import { gjsFake } from "./state";

interface RecordedHandler {
    id: number;
    settings: FakePrefsSettings;
    signal: string;
    callback: (...args: never[]) => void;
}

const handlers: RecordedHandler[] = [];
let nextHandlerId = 1;

export function __firePrefsChanged(key: string): void {
    for (const handler of [...handlers]) {
        if (handler.signal === `changed::${key}`) {
            handler.callback();
        }
    }
}

export class FakePrefsSettings {
    get_boolean(key: string): boolean {
        const value = gjsFake.prefsSettingValues.get(key);
        if (typeof value !== "boolean") {
            throw new Error(`fake prefs settings: no boolean ${key}`);
        }
        return value;
    }

    get_int(key: string): number {
        const value = gjsFake.prefsSettingValues.get(key);
        if (typeof value !== "number") {
            throw new Error(`fake prefs settings: no int ${key}`);
        }
        return value;
    }

    connect(signal: string, callback: (...args: never[]) => void): number {
        const id = nextHandlerId;
        nextHandlerId += 1;
        handlers.push({ id, settings: this, signal, callback });
        return id;
    }

    disconnect(id: number): void {
        for (let i = handlers.length - 1; i >= 0; i -= 1) {
            if (handlers[i]?.id === id && handlers[i]?.settings === this) {
                handlers.splice(i, 1);
            }
        }
    }
}

export class ExtensionPreferences {
    readonly dir = {
        get_path: (): string => "/fake/omnitiler@omnitiler.com",
    };

    getSettings(_schemaId?: string): FakePrefsSettings {
        return new FakePrefsSettings();
    }
}

