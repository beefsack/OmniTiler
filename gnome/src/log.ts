// `[omnitiler]`-prefixed diagnostics gated on the extension GSettings
// `debug-logging` boolean. Ordinary lifecycle lines ride the always-on
// prefix; hot-path detail rides log.debug behind the gate. The marker
// is the exporter's filter token, so every line carries it verbatim.

import type { WorldInlineResult } from "../../ts/world-client/src/index";

export interface OmnitilerLogger {
    info(message: string): void;
    warn(message: string): void;
    debug(message: string): void;
    // Optional gate probe so hot paths can skip formatting a
    // debug line entirely. Absent reads as "ask debug anyway".
    debugEnabled?(): boolean;
}

export interface OmnitilerLoggerOptions {
    readonly debugLogging: () => boolean;
    readonly emit?: (line: string) => void;
}

// A diagnostic row stays a single bounded journal line even when a caller
// interpolates an unexpectedly long or multiline value. Keep 512 chars of
// the message after the level prefix, then mark the truncation explicitly.
const MAX_MESSAGE_CHARS = 512;
const TRUNCATED_SUFFIX = " ...[truncated]";

function boundedMessage(message: string): string {
    let text: string;
    try {
        text = String(message);
    } catch (error) {
        void error;
        return "unprintable diagnostic";
    }
    // Journal MESSAGE is one record; embedding a newline would break the
    // one-row archive grammar and can hide the marker in later rows.
    text = text.replace(/[\u0000-\u001f\u007f]+/gu, " ");
    if (text.length > MAX_MESSAGE_CHARS) {
        return `${text.slice(0, MAX_MESSAGE_CHARS)}${TRUNCATED_SUFFIX}`;
    }
    return text;
}

export function createOmnitilerLogger(options: OmnitilerLoggerOptions): OmnitilerLogger {
    const emit = options.emit ?? ((line: string): void => {
        const scope = globalThis as { console?: { log(message: string): void } };
        scope.console?.log(line);
    });
    const debugEnabled = (): boolean => {
        try {
            return options.debugLogging() === true;
        } catch (error) {
            void error;
            return false;
        }
    };
    const emitLine = (line: string): void => {
        try {
            emit(line);
        } catch (error) {
            void error;
        }
    };
    return {
        debugEnabled(): boolean {
            return debugEnabled();
        },
        info(message: string): void {
            emitLine(`[omnitiler] ${boundedMessage(message)}`);
        },
        warn(message: string): void {
            emitLine(`[omnitiler] warn: ${boundedMessage(message)}`);
        },
        debug(message: string): void {
            if (debugEnabled()) {
                emitLine(`[omnitiler] debug: ${boundedMessage(message)}`);
            }
        },
    };
}

export function logInlineCommandFailures(
    log: OmnitilerLogger,
    debug: boolean,
    total: number,
    results: readonly WorldInlineResult[] | undefined,
): void {
    if (results === undefined) {
        return;
    }
    let failed = 0;
    for (let index = 0; index < results.length; index += 1) {
        const result = results[index];
        if (result?.outcome === "failed") {
            failed += 1;
            if (debug) {
                log.debug(`event=inline-command-failed index=${index} kind=${result.kind}`);
            }
        }
    }
    if (failed > 0) {
        log.warn(`event=inline-commands-failed count=${failed} total=${total}`);
    }
}

// No-op sink for teardown paths that must never throw.
export const silentLogger: OmnitilerLogger = {
    debugEnabled(): boolean {
        return false;
    },
    info(): void {
        return;
    },
    warn(): void {
        return;
    },
    debug(): void {
        return;
    },
};
