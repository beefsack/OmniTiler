// Accepted-reply workspace bindings: the (out, nativeBind) ->
// logical-id snapshot published only from ready, non-stale
// WorldReply rows in the current generation, and the reverse
// (out, logicalId) proof the pager resolves against. Pure over the
// bindings slice of runtime state; command submission and target
// resolution against this snapshot live in capture-loop.ts.

import type { WorldReply } from "../../ts/world-client/src/index";

export interface WorkspaceBindingsState {
    workspaceBindings: Map<string, string>;
    workspaceBoundIdentities: Set<string>;
    // Every live (out, logical id) row from the last publish, bound
    // or not. The static-secondary proof counts rows from this set;
    // optional so synthetic test states stay valid (absent proves
    // nothing).
    workspaceRowIdentities?: Set<string>;
    workspaceBindingsGeneration: number;
}

// Live proof inputs for one unbound static-secondary row: the
// selector read positively true, the proved primary output, and
// whether the row's output is a proved non-primary output. Null or
// throwing reads fail closed at the callers.
export interface StaticSecondaryProof {
    readonly primaryOnly: boolean | null;
    readonly primaryOut: string | null;
    readonly isProvedNonPrimaryOutput: (out: string) => boolean;
}

export function isProvedStaticSecondaryRow(
    state: WorkspaceBindingsState,
    out: string,
    wsId: string,
    proof: StaticSecondaryProof,
): boolean {
    if (state.workspaceBindingsGeneration < 0 || out === "" || wsId === "") {
        return false;
    }
    const identities = state.workspaceRowIdentities;
    if (identities === undefined) {
        return false;
    }
    if (proof.primaryOnly !== true || proof.primaryOut === null || proof.primaryOut === "") {
        return false;
    }
    if (out === proof.primaryOut) {
        return false;
    }
    let provedNonPrimary = false;
    try {
        provedNonPrimary = proof.isProvedNonPrimaryOutput(out) === true;
    } catch (error) {
        void error;
        return false;
    }
    if (!provedNonPrimary) {
        return false;
    }
    const identity = `${out}\u0000${wsId}`;
    if (!identities.has(identity)) {
        return false;
    }
    let rowsOnOutput = 0;
    for (const row of identities) {
        if (row.startsWith(`${out}\u0000`)) {
            rowsOnOutput += 1;
            if (rowsOnOutput > 1) {
                return false;
            }
        }
    }
    return rowsOnOutput === 1;
}

export function workspaceBindingKey(out: string, nativeBind: string): string {
    return `${out}\u0000${nativeBind}`;
}

// Publish the (out, nativeBind) -> logical-id snapshot from one
// accepted WorldReply. The snapshot replaces the previous one
// wholesale (reply rows are the full core mapping), rows without a
// native bind or a live existence prove nothing, and a key claimed
// by two different logical ids is dropped (ambiguous: fail closed
// for that cell rather than last-wins). Callers invoke this only
// for ready, non-stale replies in the current generation; failed,
// unready, stale, or superseded replies never reach here.
export function publishWorkspaceBindings(
    state: WorkspaceBindingsState,
    rows: readonly WorldReply["workspaces"][number][],
    generation: number,
): void {
    const next = new Map<string, string>();
    const conflicted = new Set<string>();
    for (const row of rows) {
        if (row.out === "" || row.bind === "" || row.id === "" || !row.exist) {
            continue;
        }
        const key = workspaceBindingKey(row.out, row.bind);
        if (conflicted.has(key)) {
            continue;
        }
        const prior = next.get(key);
        if (prior !== undefined && prior !== row.id) {
            next.delete(key);
            conflicted.add(key);
            continue;
        }
        next.set(key, row.id);
    }
    state.workspaceBindings = next;
    // Reverse (out, logicalId) proof derived once from the reply
    // rows gated by final forward-map equality: a row enters only
    // when the finished forward map still binds its exact native
    // cell to its logical id, so ambiguous native cells (dropped
    // above) fail closed for every claimant. The wire parser
    // already enforces unique (out, id); the identity conflict
    // branch keeps direct synthetic calls fail-closed too.
    // Bounded by the reply rows, replaced wholesale here, and
    // cleared with the forward authority in clearRetained.
    const boundIdentities = new Set<string>();
    const conflictedIdentities = new Set<string>();
    const identityNative = new Map<string, string>();
    for (const row of rows) {
        if (row.out === "" || row.bind === "" || row.id === "" || !row.exist) {
            continue;
        }
        const nativeKey = workspaceBindingKey(row.out, row.bind);
        if (next.get(nativeKey) !== row.id) {
            continue;
        }
        const identity = `${row.out}\u0000${row.id}`;
        if (conflictedIdentities.has(identity)) {
            continue;
        }
        const priorNative = identityNative.get(identity);
        if (priorNative !== undefined && priorNative !== nativeKey) {
            boundIdentities.delete(identity);
            conflictedIdentities.add(identity);
            continue;
        }
        identityNative.set(identity, nativeKey);
        boundIdentities.add(identity);
    }
    state.workspaceBoundIdentities = boundIdentities;
    // Live row census for the static-secondary proof: every row
    // with a proved output/identity and live existence, bound (`bind`
    // present) or born unbound (empty static secondary). Exiting
    // rows prove nothing and do not count.
    const rowIdentities = new Set<string>();
    for (const row of rows) {
        if (row.out !== "" && row.id !== "" && row.exist) {
            rowIdentities.add(`${row.out}\u0000${row.id}`);
        }
    }
    state.workspaceRowIdentities = rowIdentities;
    state.workspaceBindingsGeneration = generation;
}

// The bound logical id for one rendered pager identity, or null
// when the accepted snapshot proves nothing for it. O(1) against
// the reverse proof publishWorkspaceBindings derived from the
// final unambiguous live bindings: unbound rows (no native bind),
// exiting rows (`exist` false, dropped at publish) and ambiguous
// cells (dropped at publish) are simply absent and fail closed.
// This proves the captured identity only; it never resolves a
// different target from it.
export function boundLogicalWorkspaceId(
    state: WorkspaceBindingsState,
    out: string,
    wsId: string,
): string | null {
    if (out === "" || wsId === "") {
        return null;
    }
    return state.workspaceBoundIdentities.has(`${out}\u0000${wsId}`) ? wsId : null;
}
