//! Retained intent projection and retained-owner saves for
//! `super` publication.
//!
//! Split from [`crate::world_publish`]: the `intent_desired` projection
//! (live-scope filtering on complete inventories) and the at-most-one
//! ordinary ToggleFloat save upserted into that retained owner.

use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::WindowId;
use crate::world_report::{CommandResult, IntentDesire, WorldCommand};

impl WorldTransaction<'_> {
    /// Publication merge for the home lane: a saved row for a window
    /// whose stored home is still pending must never publish
    /// home-free - adapters persist published rows verbatim and
    /// resend them, and a home-free resend is indistinguishable from
    /// a vanished home. Attach the pending stored home.
    fn with_pending_home(
        &self,
        win: &WindowId,
        data: &Option<crate::intent_data::IntentData>,
    ) -> Option<crate::intent_data::IntentData> {
        let Some(data) = data else {
            return None;
        };
        if data.home.is_some() {
            return Some(data.clone());
        }
        // Stored pending homes only: seed-derived prepared homes are
        // core-assigned placement, never stored bytes, and must not
        // rewrite the saved row (host-owned rows stay byte-identical).
        let Some(home) = self.world.intent.pending_homes.get(win) else {
            return Some(data.clone());
        };
        Some(data.clone().with_home(home.clone()))
    }

    /// Retained intent projection: the live retained lifetime scope of the
    /// `intent_desired` map, sorted by window, including explicit null
    /// clears. Missing rows carry no authority and never appear.
    /// Publication never drains: observation, consumed, skipped, and
    /// saturated replies all retain the map. Proven-departure filtering
    /// uses the same lifetime criterion as [`Self::prune_lifetime_state`]:
    /// on a complete inventory a target carrying neither a live fact, a
    /// held row, an exclusion, nor engine/member knowledge is already
    /// departed, so a reply must never publish it (the prune drops it
    /// after publication preserves the unrelated cleanup order).
    /// Incomplete inventories prune only explicit closes (already dropped
    /// at ingest), so every retained row stays in scope.
    pub(crate) fn project_intent_desired(&self) -> Vec<IntentDesire> {
        let intent_desired = &self.world.intent.intent_desired;
        if intent_desired.is_empty() {
            return Vec::new();
        }
        if !self.world.staged.observation.inventory_complete {
            return intent_desired
                .iter()
                .map(|(win, data)| IntentDesire {
                    win: win.clone(),
                    data: self.with_pending_home(win, data),
                })
                .collect();
        }
        let raw_windows = &self.world.staged.observation.raw_windows;
        let held_windows = &self.world.staged.held_windows;
        // One borrowed live set replaces the per-row raw/held scans:
        // O(live log live + intent log live) instead of
        // O(intent * live), and no window id is cloned to build it.
        // When either side has at most one row, keep the scans
        // instead: a one-entry set serving one lookup saves no
        // comparisons.
        let live_len = raw_windows.len() + held_windows.len();
        let live: Option<BTreeSet<&WindowId>> = if intent_desired.len() > 1 && live_len > 1 {
            Some(
                raw_windows
                    .iter()
                    .map(|fact| &fact.window)
                    .chain(held_windows.iter().map(|held| &held.window))
                    .collect(),
            )
        } else {
            None
        };
        let in_scope = |id: &WindowId| -> bool {
            let live_hit = match &live {
                Some(live) => live.contains(id),
                None => {
                    raw_windows.iter().any(|fact| fact.window == *id)
                        || held_windows.iter().any(|held| held.window == *id)
                }
            };
            live_hit
                || self.world.staged.excluded.contains(id)
                || self.world.engine_knows_window_any(id)
                || self.world.workspace.members.contains_key(id)
        };
        intent_desired
            .iter()
            .filter(|(win, _)| in_scope(win))
            .map(|(win, data)| IntentDesire {
                win: win.clone(),
                data: self.with_pending_home(win, data),
            })
            .collect()
    }

    /// Upsert the ordinary ToggleFloat save for one accepted `(command,
    /// result)` pair into the retained owner, in execution order
    /// (latest-wins). Sticky mutations already updated the owner during
    /// execution; this covers only the non-sticky ordinary float/tile save.
    /// Saturated generations and sticky-blocked lifetimes suppress the
    /// save; consumed commands never reach here. A full map latches
    /// incomplete fail-closed instead of silently truncating (the admit
    /// gate covers it, so this is defensive).
    pub(crate) fn upsert_ordinary_toggle_float_save(
        &mut self,
        command: &WorldCommand,
        result: &Option<CommandResult>,
    ) {
        if self.world.intent.intent_sticky_saturated {
            return;
        }
        let Some((win, data)) = self.ordinary_toggle_float_save(command, result) else {
            return;
        };
        self.upsert_retained_intent_desire(&win, Some(data));
    }

    /// At-most-one canonical explicit float/tile save for a successful
    /// ToggleFloat: exactly
    /// `{"v":1,"float":<bool>,"stickyPrior":null}` for the command window.
    /// The bool is verified from both the command result variant and the
    /// committed post-state, which must agree: a float save needs a
    /// non-automatic exception, an unfloat save needs a tiled link (the
    /// fixed-tile override already committed transactionally through the
    /// lifecycle suppress origin; the save records it, never clears it).
    /// A no-space retry (`rect: None`, `no_space: true`) yields nothing:
    /// the window never left float, so no tile may be manufactured and
    /// no redundant float is recorded. Rejected, held, non-toggle,
    /// restore, and bootstrap reports yield nothing, as do reports under
    /// a sticky block or the saturation latch. Duplicate requests repeat
    /// the cached reply (and its projection); a later consumed command
    /// report carries no Float result and yields nothing.
    fn ordinary_toggle_float_save(
        &self,
        command: &WorldCommand,
        command_result: &Option<CommandResult>,
    ) -> Option<(WindowId, crate::intent_data::IntentData)> {
        if self.world.intent.intent_sticky_saturated {
            return None;
        }
        let window = match command {
            WorldCommand::Operation(crate::boundary::CoreCommand::ToggleFloat {
                window: crate::directional::WindowSubject::Window(window),
                ..
            }) => window.clone(),
            _ => return None,
        };
        if self.world.intent.intent_sticky_blocks.contains(&window) {
            return None;
        }
        let (result_window, rect, no_space) = match command_result {
            Some(CommandResult::Float {
                window,
                rect,
                no_space,
            }) => (window, rect, no_space),
            _ => return None,
        };
        if result_window != &window || *no_space {
            return None;
        }
        let float = if rect.is_some() {
            if !self.world.is_exception_window_any(&window)
                || self.world.layout().is_automatic_fixed_float_any(&window)
            {
                return None;
            }
            true
        } else {
            if !self.world.is_tiled_window_any(&window) {
                return None;
            }
            false
        };
        Some((
            window,
            crate::intent_data::IntentData::new(Some(float), None),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directional::{OutputId, WorkspaceId};
    use crate::intent_data::IntentData;
    use crate::session::DomainKey;
    use crate::world_engine::{StagedObservation, WorldEngine};
    use crate::world_members::MemberState;
    use crate::world_report::{HeldWindowRow, RowDiagnosticKind};
    use crate::world_v4_support_tests::fact;
    use std::sync::Arc;

    fn window(i: usize) -> WindowId {
        WindowId(format!("win-{i:02}"))
    }

    fn data(i: usize) -> Option<IntentData> {
        if i.is_multiple_of(2) {
            Some(IntentData::new(Some(true), None))
        } else {
            None
        }
    }

    fn held(window: &WindowId, ordinal: usize) -> HeldWindowRow {
        HeldWindowRow {
            window: window.clone(),
            ordinal,
            output: None,
            has_native_workspace: false,
            diagnostic: None,
            kind: RowDiagnosticKind::InvalidFact,
        }
    }

    #[test]
    fn project_intent_desired_filters_departed_in_map_order() {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        // Empty retained map publishes nothing.
        assert!(engine.tx_ro(|tx| tx.project_intent_desired()).is_empty());

        // 40 retained rows, by index lane: raw-only, held-only,
        // excluded-only, member-only, then departed (no lane). Rows are
        // inserted in reverse; publication order is the map's ascending
        // window order.
        for (i, id) in (0..40).map(|i| (i, window(i))).rev() {
            engine.world.intent.intent_desired.insert(id, data(i));
        }

        let mut raw_windows: Vec<crate::world_report::WindowFact> = (0..40)
            .filter(|i| i % 5 == 0)
            .map(|i| fact(&window(i).0, "out-a", i32::try_from(i).unwrap() * 10))
            .collect();
        // Duplicate live rows and non-intent noise rows change no output.
        raw_windows.push(raw_windows[0].clone());
        raw_windows.extend((0..12).map(|n| fact(&format!("noise-{n:02}"), "out-a", n)));

        let held_only: Vec<WindowId> = (0..40).filter(|i| i % 5 == 1).map(window).collect();
        let mut held_windows: Vec<HeldWindowRow> = held_only
            .iter()
            .enumerate()
            .map(|(ordinal, id)| held(id, ordinal))
            .collect();
        held_windows.push(held_windows[0].clone());
        held_windows.extend((0..4).map(|n| held(&WindowId(format!("noise-held-{n:02}")), 100 + n)));

        for i in (0..40).filter(|i| i % 5 == 2) {
            engine.world.staged.excluded.insert(window(i));
        }
        for i in (0..40).filter(|i| i % 5 == 3) {
            engine.world.workspace.members.insert(
                window(i),
                MemberState {
                    home: DomainKey {
                        output: OutputId("out-a".to_owned()),
                        workspace: WorkspaceId("ws-1".to_owned()),
                    },
                    floating: false,
                    minimized: false,
                    geometry: None,
                },
            );
        }
        engine.world.staged.observation = Arc::new(StagedObservation {
            inventory_complete: true,
            raw_windows,
            ..StagedObservation::default()
        });
        engine.world.staged.held_windows = held_windows;

        let expected: Vec<IntentDesire> = (0..40)
            .filter(|i| i % 5 != 4)
            .map(|i| IntentDesire {
                win: window(i),
                data: data(i),
            })
            .collect();
        assert_eq!(engine.tx_ro(|tx| tx.project_intent_desired()), expected);

        // Incomplete inventory: every retained row is in scope,
        // departed included, in the same order with the same data.
        engine.world.staged.observation = Arc::new(StagedObservation::default());
        let all: Vec<IntentDesire> = (0..40)
            .map(|i| IntentDesire {
                win: window(i),
                data: data(i),
            })
            .collect();
        assert_eq!(engine.tx_ro(|tx| tx.project_intent_desired()), all);
    }
}
