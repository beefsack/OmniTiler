// `[omnitiler]`-prefixed diagnostics gated on the extension GSettings
// `debug-logging` boolean. Ordinary lifecycle lines ride the always-on
// prefix; hot-path detail rides log.debug behind the gate. The marker
// is the exporter's filter token, so every line carries it verbatim.

export interface OmnitilerLogger {
    info(message: string): void;
    warn(message: string): void;
    debug(message: string): void;
}

export interface OmnitilerLoggerOptions {
    readonly debugLogging: () => boolean;
    readonly emit?: (line: string) => void;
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
    return {
        info(message: string): void {
            emit(`[omnitiler] ${message}`);
        },
        warn(message: string): void {
            emit(`[omnitiler] warn: ${message}`);
        },
        debug(message: string): void {
            if (debugEnabled()) {
                emit(`[omnitiler] debug: ${message}`);
            }
        },
    };
}

// No-op sink for teardown paths that must never throw.
export const silentLogger: OmnitilerLogger = {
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
