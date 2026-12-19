import { gjsFake, type FakeSettings } from "./state";

export class Extension {
    getSettings(_schemaId?: string): FakeSettings {
        if (gjsFake.settings === null) {
            throw new Error("fake settings not installed");
        }
        return gjsFake.settings;
    }

    enable(): void {
        // base no-op
    }

    disable(): void {
        // base no-op
    }
}

export default Extension;
