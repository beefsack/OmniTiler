import { isOpaqueId } from "./seq";

const V4_STRING_HEX = "0123456789abcdef";

// Canonical v4 string writer: byte-identical to the Rust canonical
// writers over the wire alphabet. `"` and `\` use short escapes, every
// C0 control spells lowercase `\u00xx` (including the five controls
// JSON.stringify would spell short: \b \t \n \f \r), all other
// characters pass through verbatim.
export function encodeV4String(value: string): string {
    let out = '"';
    for (let i = 0; i < value.length; i += 1) {
        const c = value.charCodeAt(i);
        if (c === 34) {
            out += '\\"';
        } else if (c === 92) {
            out += "\\\\";
        } else if (c < 32) {
            out += `\\u00${V4_STRING_HEX[(c >> 4) & 15] as string}${V4_STRING_HEX[c & 15] as string}`;
        } else {
            out += value.charAt(i);
        }
    }
    return `${out}"`;
}

// Canonical v4 integer writer: finite safe integers spell decimally
// (shortest round-trip, no exponent, -0 spells "0"). Anything else
// (non-numbers, non-integers, non-finite, unsafe) has no canonical
// spelling and fails closed as null.
function encodeV4Int(value: unknown): string | null {
    if (typeof value !== "number" || !Number.isSafeInteger(value)) {
        return null;
    }
    return value === 0 ? "0" : String(value);
}

function encodeV4Bool(value: boolean): string {
    return value ? "true" : "false";
}

function encodeV4NullableBool(value: boolean | null): string {
    return value === null ? "null" : encodeV4Bool(value);
}

function encodeV4NullableId(value: string | null): string | null {
    if (value === null) {
        return "null";
    }
    return isOpaqueId(value) ? encodeV4String(value) : null;
}

function encodeV4EmptyOrId(value: string): string | null {
    if (value === "") {
        return '""';
    }
    return isOpaqueId(value) ? encodeV4String(value) : null;
}

function encodeV4Rect(rect: { x: number; y: number; w: number; h: number } | null): string | null {
    if (rect === null) {
        return "null";
    }
    const x = encodeV4Int(rect.x);
    const y = encodeV4Int(rect.y);
    const w = encodeV4Int(rect.w);
    const h = encodeV4Int(rect.h);
    return x === null || y === null || w === null || h === null ? null : `[${x},${y},${w},${h}]`;
}



function encodeV4RectTuple(rect: readonly [number, number, number, number] | null): string | null {
    if (rect === null) {
        return "null";
    }
    const x = encodeV4Int(rect[0]);
    const y = encodeV4Int(rect[1]);
    const w = encodeV4Int(rect[2]);
    const h = encodeV4Int(rect[3]);
    return x === null || y === null || w === null || h === null ? null : `[${x},${y},${w},${h}]`;
}
function encodeV4Hints(hints: {
    minW: number | null; minH: number | null; maxW: number | null; maxH: number | null;
} | null): string | null {
    if (hints === null) {
        return "null";
    }
    const bound = (b: number | null): string | null => (b === null ? "null" : encodeV4Int(b));
    const minW = bound(hints.minW);
    const minH = bound(hints.minH);
    const maxW = bound(hints.maxW);
    const maxH = bound(hints.maxH);
    return minW === null || minH === null || maxW === null || maxH === null
        ? null
        : `{"minW":${minW},"minH":${minH},"maxW":${maxW},"maxH":${maxH}}`;
}

export {
    encodeV4Bool, encodeV4EmptyOrId, encodeV4Hints, encodeV4Int, encodeV4NullableBool, encodeV4NullableId,
    encodeV4Rect, encodeV4RectTuple,
};
