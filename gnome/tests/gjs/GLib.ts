import { gjsFake } from "./state";

class FakeVariant {
    readonly deep = true;

    constructor(
        readonly format: string,
        readonly value: unknown,
    ) {}

    unpack(): unknown {
        return this.value;
    }

    deep_unpack(): unknown {
        return this.value;
    }

    get_string(): string {
        return String(this.value);
    }
}

const GLibDefault = {
    Variant: FakeVariant,
    uuid_string_random(): string {
        gjsFake.uuidCounter += 1;
        return `00000000-0000-4000-8000-${String(gjsFake.uuidCounter).padStart(12, "0")}`;
    },
    source_remove(_id: number): void {
        // recording only
    },
};

export default GLibDefault;
