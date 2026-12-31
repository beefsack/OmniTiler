//! Host-owned native workspace adoption (capability-gated).
//!
//! Split from [`crate::world_engine`]: same `impl WorldEngine` ownership,
//! only relocated for source size. Maps `(output, native desktop id)` to
//! stable core logical workspace ids, preserves native order at initial
//! adoption, binds outside-created native desktops, and derives logical
//! receipts from native evidence for the existing homing/settlement path.
//! No behavior change when `host_owned_workspace_domains` is off.

pub(crate) use convergence::demoted_spare_clean;

mod convergence;
mod creation;
mod lookup;
mod retirement;

use crate::world_report::{NativeObservation, ScreenReport};

/// True when the shared first-appearance union across sorted outputs
/// would reverse some output's reported native order. Choosing another
/// merge order is unresolved, so the fresh projection is ambiguous.
/// Identical lists and disjoint lists are consistent. Pure shape over
/// borrowed screens/native: outputs without a row carry no information
/// and are skipped. Source-report callers pass their report lanes;
/// staged callers pass the current staged screens and raw native rows.
pub(crate) fn shared_order_conflict(
    screens: &[ScreenReport],
    native: &[NativeObservation],
) -> bool {
    let mut ordered: Vec<&str> = screens
        .iter()
        .map(|screen| screen.output.0.as_str())
        .collect();
    ordered.sort();
    let mut union: Vec<&str> = Vec::new();
    for output in &ordered {
        if let Some(entry) = native.iter().find(|entry| entry.output.0 == *output) {
            for id in &entry.native_order {
                if !union.contains(&id.as_str()) {
                    union.push(id);
                }
            }
        }
    }
    let position = |id: &str| union.iter().position(|member| *member == id);
    for output in &ordered {
        if let Some(entry) = native.iter().find(|entry| entry.output.0 == *output) {
            let mut last: Option<usize> = None;
            for id in &entry.native_order {
                let Some(at) = position(id) else {
                    continue;
                };
                if last.is_some_and(|previous| at <= previous) {
                    return true;
                }
                last = Some(at);
            }
        }
    }
    false
}
