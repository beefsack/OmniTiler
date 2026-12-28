import GLib from "gi://GLib";
import type { WorldAfterShown, WorldReply } from "../../ts/world-client/src/index";
import { carriedRectTuple, readFrameRect, readRawHidden } from "./compat";
import { appIdFor, windowLivenessOk } from "./observe";
import type { RuntimeState } from "./runtime-state";

const OWNED_FOCUS_READINESS_LIMIT_MS = 500;
const LATE_READINESS_MAX_AGE_MS = 30_000;
const LATE_READINESS_CAPACITY = 16;
type Request = NonNullable<WorldReply["focusRequest"]>;

interface Wait {
    readonly id: string;
    readonly out: string;
    readonly target: string;
    readonly members: WorldAfterShown["members"];
    readonly started: number;
    source: number | null;
    expired: boolean;
    spent: boolean;
}

export interface OwnedFocusDeadline {
    wait: Wait | null;
    readonly late: Map<string, { wait: Wait; expiredAt: number }>;
    expiryCount: number;
}

function elapsed(wait: Wait): number {
    return Math.floor((GLib.get_monotonic_time() - wait.started) / 1000);
}

function stop(wait: Wait): void {
    const source = wait.source;
    wait.source = null;
    if (source !== null) {
        try {
            GLib.source_remove(source);
        } catch {
            // The callback also checks that its wait is still current.
        }
    }
}

export function cancelOwnedFocusDeadline(state: RuntimeState): void {
    const deadline = state.ownedFocusDeadline;
    if (deadline.wait !== null) {
        stop(deadline.wait);
        deadline.wait = null;
    }
    deadline.late.clear();
}

export function retireOwnedFocusDeadline(state: RuntimeState, request: Request | null): void {
    const deadline = state.ownedFocusDeadline;
    if (deadline.wait !== null && (deadline.wait.id !== request?.id || request.afterShown === null)) {
        stop(deadline.wait);
        deadline.wait = null;
    }
}

export function ownedFocusMemberWaiting(state: RuntimeState, id: string): boolean {
    const { wait } = state.ownedFocusDeadline;
    return wait !== null && !wait.expired && wait.members.some(member => member.win === id);
}

function memberBlocker(state: RuntimeState, member: WorldAfterShown["members"][number]): string | null {
    const win = state.liveIndex.get(member.win);
    if (win === undefined || !windowLivenessOk(win)) {
        return "missing";
    }
    try {
        if (win.minimized !== false) {
            return win.minimized === true ? "minimised" : "unreadable";
        }
        if (state.visibility?.isLedgered(win) === true) {
            return "inhibited";
        }
        const hidden = readRawHidden(win);
        if (hidden !== false) {
            return hidden === true ? "hidden" : "unreadable";
        }
        const monitor = win.get_monitor();
        if (!state.outputs.some(row => row.monitorIndex === monitor && row.out === member.out)) {
            return "output-unproven";
        }
        const frame = carriedRectTuple(readFrameRect(win));
        if (frame === null || (member.frame !== null && frame.some((value, index) => value !== member.frame![index]))) {
            return "frame-unproven";
        }
        return null;
    } catch {
        return "unreadable";
    }
}

function identity(state: RuntimeState, wait: Wait): string {
    const win = state.liveIndex.get(wait.target);
    const app = win === undefined ? null : appIdFor(win);
    return `request_id=${wait.id} output=${JSON.stringify(wait.out)} app=${JSON.stringify(app !== null && !/[\\/]/u.test(app) ? app.slice(0, 80) : null)}`;
}

export function noteOwnedFocusLateReadiness(state: RuntimeState, shownId?: string): void {
    const late = state.ownedFocusDeadline.late;
    if (late.size === 0) {
        return;
    }
    const now = GLib.get_monotonic_time();
    for (const [id, { wait, expiredAt }] of late) {
        if (now - expiredAt >= LATE_READINESS_MAX_AGE_MS * 1000) {
            late.delete(id);
            continue;
        }
        if (shownId !== undefined && !wait.members.some(member => member.win === shownId)) {
            continue;
        }
        const blockers = wait.members.map(member => memberBlocker(state, member));
        if (blockers.every(reason => reason === null)) {
            state.log.warn(`event=owned-focus-readiness-late ${identity(state, wait)} elapsed_ms=${elapsed(wait)} limit_ms=${OWNED_FOCUS_READINESS_LIMIT_MS}`);
            late.delete(id);
        } else if (blockers.includes("missing")) {
            late.delete(id);
        }
    }
}

function expire(state: RuntimeState, wait: Wait): void {
    if (wait.expired) {
        return;
    }
    stop(wait);
    wait.expired = true;
    const reasons = new Map<string, number>();
    for (const member of wait.members) {
        const reason = memberBlocker(state, member);
        if (reason !== null) {
            reasons.set(reason, (reasons.get(reason) ?? 0) + 1);
        }
    }
    const deadline = state.ownedFocusDeadline;
    deadline.expiryCount += 1;
    const count = [...reasons.values()].reduce((sum, n) => sum + n, 0);
    const summary = [...reasons].map(([reason, n]) => `${reason}:${n}`).join(",") || "arrival-unproven";
    state.log.warn(`event=owned-focus-readiness-expired ${identity(state, wait)} elapsed_ms=${elapsed(wait)} limit_ms=${OWNED_FOCUS_READINESS_LIMIT_MS} unready_members=${count} reasons=${summary} session_count=${deadline.expiryCount}`);
    if (count > 0 && !reasons.has("missing")) {
        if (deadline.late.size >= LATE_READINESS_CAPACITY) {
            const oldest = deadline.late.keys().next();
            if (!oldest.done) {
                deadline.late.delete(oldest.value);
            }
        }
        deadline.late.set(wait.id, { wait, expiredAt: GLib.get_monotonic_time() });
    }
}

export function ownedFocusDeadlineDisposition(state: RuntimeState, id: string): "expired" | "spent" | undefined {
    const wait = state.ownedFocusDeadline.wait;
    if (wait === null || wait.id !== id) {
        return undefined;
    }
    return wait.spent ? "spent" : wait.expired ? "expired" : undefined;
}

export function finishOwnedFocusApply(
    state: RuntimeState,
    request: Request | null,
    disposition: "called" | "not-called" | undefined,
    wake: () => void,
): void {
    retireOwnedFocusDeadline(state, request);
    const deadline = state.ownedFocusDeadline;
    const current = deadline.wait;
    if (disposition !== undefined) {
        if (current !== null) {
            stop(current);
            if (!current.expired) {
                if (disposition === "called") {
                    state.log.debug(`event=owned-focus-readiness-complete ${identity(state, current)} elapsed_ms=${elapsed(current)}`);
                }
                deadline.wait = null;
            } else {
                current.spent = true;
            }
        }
        return;
    }
    if (current !== null) {
        if (!current.expired && elapsed(current) >= OWNED_FOCUS_READINESS_LIMIT_MS) {
            expire(state, current);
            wake();
        }
        return;
    }
    if (request?.afterShown == null) {
        return;
    }
    const wait: Wait = {
        id: request.id, out: request.out, target: request.target, members: request.afterShown.members,
        started: GLib.get_monotonic_time(), source: null, expired: false, spent: false,
    };
    deadline.wait = wait;
    wait.source = GLib.timeout_add(GLib.PRIORITY_DEFAULT, OWNED_FOCUS_READINESS_LIMIT_MS, () => {
        if (deadline.wait === wait && elapsed(wait) < OWNED_FOCUS_READINESS_LIMIT_MS) {
            return true;
        }
        wait.source = null;
        if (deadline.wait === wait && !wait.expired) {
            // If the members are already ready, let one last apply prove
            // the full arrival. Its remaining wait, if any, expires.
            if (wait.members.some(member => memberBlocker(state, member) !== null)) {
                expire(state, wait);
            }
            wake();
        }
        return false;
    });
}
