//! Owned intent import, provenance, fence, and save/clear target substate
//! for [`crate::world_engine::WorldState`].

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::WindowId;
use crate::intent_data::{IntentData, IntentHome, decode_intent_data};
use crate::session::DomainKey;
use crate::world_engine::ExcludedIntent;
use crate::world_report::{IntentRecord, MAX_INTENT_DESIRED, MAX_INTENT_RECORDS, WindowFact};

#[derive(Debug, Clone)]
pub(crate) struct IntentState {
    pub(crate) excluded_intent: BTreeMap<WindowId, ExcludedIntent>,
    pub(crate) pending_intent: BTreeMap<WindowId, IntentData>,
    /// Admitted pending stored homes keyed by window, split from the
    /// record's `home` lane at ingest. Filled only where the host's
    /// level-triggered visibility means core assigns homes; elsewhere the
    /// lane is stripped and never stored. Consumed by member reconcile's
    /// newcomer placement, then dropped.
    pub(crate) pending_homes: BTreeMap<WindowId, IntentHome>,
    /// Stored homes already resolved to live domains before publication
    /// (rows created up front so the first reply is consistent). Filled
    /// by the prepare pass for admitted newcomers; consumed by member
    /// reconcile's newcomer placement. A subset of `pending_homes` keys
    /// at prepare time and carries no separate ledger charge.
    pub(crate) prepared_homes: BTreeMap<WindowId, DomainKey>,
    /// First-admission home seeds (native workspace indices) for
    /// windows with no stored intent at all, under the same
    /// level-triggered gate as stored homes. Consumed by member
    /// reconcile's newcomer placement (through `prepared_homes` when
    /// the prepare pass resolves them), then dropped; a seed seen for
    /// an already-homed window is dropped unused.
    pub(crate) pending_seeds: BTreeMap<WindowId, u32>,
    pub(crate) intent_conflicts: BTreeSet<WindowId>,
    pub(crate) intent_admitted: BTreeSet<WindowId>,
    pub(crate) restored_floats: BTreeSet<WindowId>,
    pub(crate) restored_sticky: BTreeMap<WindowId, bool>,
    /// Live-only rule-only sticky origin (S3 D3): the window became
    /// sticky while floated only by an app rule, so sticky-off clears the
    /// intent slot and re-evaluates current rules instead of saving
    /// manual float/tile provenance. Captured by command-driven
    /// sticky-on and latched for adopted native sticky observations;
    /// never imported, so a restart while sticky loses it (the saved
    /// `stickyPrior:true` then keeps the float on unstick, per the
    /// ratified exception). Rides the restored-sticky episode (or an
    /// adopted native-sticky episode) and carries no separate ledger
    /// charge in `ledger_used`.
    pub(crate) live_rule_only_sticky: BTreeSet<WindowId>,
    pub(crate) intent_desired: BTreeMap<WindowId, Option<IntentData>>,
    pub(crate) sticky_saved_incomplete: bool,
    pub(crate) sticky_visible_rev: BTreeMap<WindowId, u64>,
    pub(crate) intent_sticky_blocks: BTreeSet<WindowId>,
    pub(crate) intent_sticky_saturated: bool,
    #[cfg(test)]
    pub(crate) ingest_calls: u64,
    #[cfg(test)]
    pub(crate) ingest_trials: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl Default for IntentState {
    fn default() -> Self {
        Self::new()
    }
}

impl IntentState {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            excluded_intent: BTreeMap::new(),
            pending_intent: BTreeMap::new(),
            pending_homes: BTreeMap::new(),
            prepared_homes: BTreeMap::new(),
            pending_seeds: BTreeMap::new(),
            intent_conflicts: BTreeSet::new(),
            intent_admitted: BTreeSet::new(),
            restored_floats: BTreeSet::new(),
            restored_sticky: BTreeMap::new(),
            live_rule_only_sticky: BTreeSet::new(),
            intent_desired: BTreeMap::new(),
            sticky_saved_incomplete: false,
            sticky_visible_rev: BTreeMap::new(),
            intent_sticky_blocks: BTreeSet::new(),
            intent_sticky_saturated: false,
            #[cfg(test)]
            ingest_calls: 0,
            #[cfg(test)]
            ingest_trials: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    /// Joint intent ledger occupancy: pending restores plus conflict marks
    /// plus sticky save blocks plus retained sticky-prior provenance share
    /// the single [`MAX_INTENT_RECORDS`] cap, so every insert branch (and the
    /// sticky-block insert) must gate on this, never on a partial sum. A
    /// pending-to-retained sticky commit removes the pending entry first, so
    /// it holds the joint count steady. The pending lanes of one stored
    /// record (intent plus its split home lane) charge once per window,
    /// not once per lane; seeds are disjoint from both lanes (a stored
    /// record clears the window's seed at ingest and derivation skips
    /// windows with pending intent, home, desired, or conflict marks),
    /// so only a home whose window carries neither lane charges on its
    /// own.
    #[must_use]
    pub(crate) fn ledger_used(&self) -> usize {
        let homes_own_lane = self
            .pending_homes
            .keys()
            .filter(|win| {
                !self.pending_intent.contains_key(*win) && !self.pending_seeds.contains_key(*win)
            })
            .count();
        self.pending_intent.len()
            + homes_own_lane
            + self.pending_seeds.len()
            + self.intent_conflicts.len()
            + self.intent_sticky_blocks.len()
            + self.restored_sticky.len()
    }

    /// Record one lifetime-scoped save block for deferred sticky intent.
    /// Jointly bounded with pending/conflicts by [`MAX_INTENT_RECORDS`]: when
    /// the bound leaves no room, the generation-scoped saturation latch trips
    /// instead and every save is suppressed until handshake reset.
    pub(crate) fn insert_sticky_block(&mut self, win: &WindowId) {
        if self.intent_sticky_blocks.contains(win) {
            return;
        }
        if self.ledger_used() < MAX_INTENT_RECORDS {
            self.intent_sticky_blocks.insert(win.clone());
        } else {
            self.intent_sticky_saturated = true;
        }
    }

    /// First-accepted retained desire initializer: inserts only when no
    /// retained target exists (no late clobber of runtime intent). A cap
    /// drop latches `sticky_saved_incomplete` fail-closed instead of silently
    /// losing the exact prior.
    pub(crate) fn remember_first_sticky_saved(&mut self, win: &WindowId, data: IntentData) {
        if self.intent_desired.contains_key(win) {
            return;
        }
        if self.intent_desired.len() < MAX_INTENT_DESIRED {
            self.intent_desired.insert(win.clone(), Some(data));
        } else {
            self.sticky_saved_incomplete = true;
        }
    }

    /// Retained desire upsert for accepted runtime mutations, in execution
    /// order (latest-wins per window).
    pub(crate) fn upsert_retained_desire(&mut self, win: &WindowId, data: Option<IntentData>) {
        if self.intent_desired.contains_key(win) {
            self.intent_desired.insert(win.clone(), data);
            return;
        }
        if self.intent_desired.len() < MAX_INTENT_DESIRED {
            self.intent_desired.insert(win.clone(), data);
        } else {
            self.sticky_saved_incomplete = true;
        }
    }

    /// Conflicting imports invalidate any first-cached exact prior: drop
    /// the bogus retained target and latch incomplete fail-closed.
    pub(crate) fn drop_saved_as_conflicting(&mut self, win: &WindowId) {
        self.intent_desired.remove(win);
        self.sticky_saved_incomplete = true;
    }

    pub(crate) fn ingest_rows(
        &mut self,
        own_pid: Option<&str>,
        closed_ids: &[WindowId],
        raw_windows: &[WindowFact],
        intent_records: &[IntentRecord],
        restore_homes: bool,
        member_windows: &BTreeSet<WindowId>,
    ) {
        #[cfg(test)]
        {
            self.ingest_calls = self.ingest_calls.saturating_add(1);
            self.ingest_trials
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let closed: BTreeSet<&WindowId> = closed_ids.iter().collect();
        for id in closed_ids {
            self.pending_intent.remove(id);
            self.pending_homes.remove(id);
            self.prepared_homes.remove(id);
            self.pending_seeds.remove(id);
            self.intent_conflicts.remove(id);
            self.intent_admitted.remove(id);
            self.restored_floats.remove(id);
            self.restored_sticky.remove(id);
            self.live_rule_only_sticky.remove(id);
            self.intent_sticky_blocks.remove(id);
            self.intent_desired.remove(id);
            self.sticky_visible_rev.remove(id);
        }
        let mut own_proven: BTreeSet<WindowId> = BTreeSet::new();
        if let Some(own) = own_pid {
            for fact in raw_windows {
                if fact.process_id.as_deref() == Some(own) {
                    own_proven.insert(fact.window.clone());
                }
            }
        }
        for id in &own_proven {
            self.pending_intent.remove(id);
            self.pending_homes.remove(id);
            self.prepared_homes.remove(id);
            self.pending_seeds.remove(id);
            self.intent_conflicts.remove(id);
            self.restored_floats.remove(id);
            self.restored_sticky.remove(id);
            self.live_rule_only_sticky.remove(id);
            self.intent_sticky_blocks.remove(id);
            self.intent_desired.remove(id);
            self.sticky_visible_rev.remove(id);
        }
        let mut grouped: BTreeMap<&WindowId, BTreeSet<&str>> = BTreeMap::new();
        for record in intent_records {
            if closed.contains(&record.win) || own_proven.contains(&record.win) {
                continue;
            }
            grouped
                .entry(&record.win)
                .or_default()
                .insert(record.data.as_str());
        }
        let recorded: BTreeSet<WindowId> = grouped.keys().map(|win| (*win).clone()).collect();
        for (win, raws) in grouped {
            if self.intent_admitted.contains(win) {
                continue;
            }
            if raws.iter().any(|raw| {
                matches!(
                    decode_intent_data(raw),
                    Ok(data) if data.sticky_prior.is_some()
                )
            }) {
                self.insert_sticky_block(win);
            }
            if self.intent_conflicts.contains(win) {
                continue;
            }
            if raws.len() > 1 {
                self.pending_intent.remove(win);
                self.pending_homes.remove(win);
                self.prepared_homes.remove(win);
                self.pending_seeds.remove(win);
                self.drop_saved_as_conflicting(win);
                if self.ledger_used() < MAX_INTENT_RECORDS {
                    self.intent_conflicts.insert(win.clone());
                } else {
                    self.sticky_saved_incomplete = true;
                }
                continue;
            }
            let raw = raws.iter().next().expect("grouped raw");
            let decoded = match decode_intent_data(raw) {
                Ok(data) => data,
                Err(_) => continue,
            };
            // Split the home lane off the float/sticky record: pending
            // intent stays home-free exactly as before, and the home is
            // kept only where this host restores homes. Elsewhere it is
            // stripped, so stored records stay byte-identical there.
            let mut decoded = decoded;
            let stored_home = decoded.home.take();
            // A stored record wins over a derived seed whenever it
            // lands: clear the seed before any ledger charge below so
            // the seed never charges alongside its own record.
            self.pending_seeds.remove(win);
            // Already a workspace member: its stored home was consumed
            // at admission (hidden/held members are never marked
            // intent_admitted), so re-intaking it would only arm a
            // false home_conflict against the next real home move.
            if restore_homes && !member_windows.contains(win) {
                // Conflicting stored homes across reports (the window
                // still unadmitted): a different stored home conflicts
                // exactly like a conflicting float/sticky import below.
                // A present-but-home-free record never conflicts: core
                // published home-free saved rows for unadmitted windows
                // and adapters resend durable rows verbatim, so the
                // first pending (and any prepared) home is kept and no
                // float/sticky intent drops with the missing lane. The
                // publication merge re-attaches the kept home.
                let home_conflict = stored_home.is_some()
                    && self
                        .pending_homes
                        .get(win)
                        .is_some_and(|existing| stored_home.as_ref() != Some(existing));
                if home_conflict {
                    self.pending_intent.remove(win);
                    self.pending_homes.remove(win);
                    self.prepared_homes.remove(win);
                    self.pending_seeds.remove(win);
                    self.drop_saved_as_conflicting(win);
                    if self.ledger_used() < MAX_INTENT_RECORDS {
                        self.intent_conflicts.insert(win.clone());
                    } else {
                        self.sticky_saved_incomplete = true;
                    }
                    continue;
                }
                if let Some(home) = stored_home
                    && !self.pending_homes.contains_key(win)
                {
                    // A window already carrying its split intent lane
                    // charges zero net for the home lane, so the cap
                    // must not drop it (and latch incomplete) here.
                    if self.ledger_used() < MAX_INTENT_RECORDS
                        || self.pending_intent.contains_key(win)
                    {
                        self.pending_homes.insert(win.clone(), home);
                    } else {
                        self.sticky_saved_incomplete = true;
                    }
                }
            }
            let decoded_null = decoded.float.is_none() && decoded.sticky_prior.is_none();
            // Boundary compare covers the float/sticky lanes only: the
            // home lane is placement state, not saved intent, so a
            // cached home (projection/sync merge) never conflicts it.
            let saved_boundary_conflict = self
                .intent_desired
                .get(win)
                .and_then(|cached| cached.clone())
                .is_some_and(|cached| {
                    (cached.float, cached.sticky_prior) != (decoded.float, decoded.sticky_prior)
                        && (decoded_null
                            || (cached.float.is_none() && cached.sticky_prior.is_none()))
                });
            if saved_boundary_conflict {
                self.drop_saved_as_conflicting(win);
                self.pending_homes.remove(win);
                self.prepared_homes.remove(win);
                self.pending_seeds.remove(win);
            }
            if decoded_null {
                if !saved_boundary_conflict {
                    self.remember_first_sticky_saved(win, decoded);
                }
                continue;
            }
            match self.pending_intent.get(win).cloned() {
                Some(existing) if existing == decoded => {
                    if !saved_boundary_conflict {
                        self.remember_first_sticky_saved(win, decoded);
                    }
                }
                Some(_) => {
                    self.pending_intent.remove(win);
                    self.pending_homes.remove(win);
                    self.prepared_homes.remove(win);
                    self.pending_seeds.remove(win);
                    self.drop_saved_as_conflicting(win);
                    if self.ledger_used() < MAX_INTENT_RECORDS {
                        self.intent_conflicts.insert(win.clone());
                    } else {
                        self.sticky_saved_incomplete = true;
                    }
                }
                None => {
                    // A window already carrying its split home lane
                    // charges zero net for the intent lane, so the cap
                    // must not drop it (and latch incomplete) here.
                    if self.ledger_used() < MAX_INTENT_RECORDS
                        || self.pending_homes.contains_key(win)
                    {
                        self.pending_intent.insert(win.clone(), decoded.clone());
                        if !saved_boundary_conflict {
                            self.remember_first_sticky_saved(win, decoded);
                        }
                    } else {
                        self.sticky_saved_incomplete = true;
                        self.remember_first_sticky_saved(win, decoded);
                    }
                }
            }
        }
        self.derive_pending_seeds(raw_windows, &recorded, &own_proven, restore_homes);
    }

    /// Derive pending home seeds from this ingest's raw facts: a seed
    /// is kept only under the stored-homes gate (`restore_homes`) and
    /// only for a window with no stored intent at all. Any stored
    /// record counts as intent - a home lane, a float/sticky-only
    /// record, even a decoded-null one - because the adapter only
    /// sends records it stored; pending intent, a conflict mark, or a
    /// retained desired entry from an earlier ingest blocks the seed
    /// the same way. Stored intent therefore always wins over a seed.
    fn derive_pending_seeds(
        &mut self,
        raw_windows: &[WindowFact],
        recorded: &BTreeSet<WindowId>,
        own_proven: &BTreeSet<WindowId>,
        restore_homes: bool,
    ) {
        // A record arriving in a later ingest than a derived seed
        // clears it: stored intent always wins, whenever it lands.
        for win in recorded {
            self.pending_seeds.remove(win);
        }
        if !restore_homes {
            return;
        }
        for fact in raw_windows {
            let Some(seed) = fact.home_seed else {
                continue;
            };
            let win = &fact.window;
            if fact.sticky == Some(true) {
                // Sticky windows are never homed and never reach seed
                // consumption; drop the seed here, as stored homes are
                // dropped for sticky windows at ingest.
                continue;
            }
            if own_proven.contains(win)
                || recorded.contains(win)
                || self.pending_intent.contains_key(win)
                || self.pending_homes.contains_key(win)
                || self.intent_conflicts.contains(win)
                || self.intent_desired.contains_key(win)
            {
                continue;
            }
            if !self.pending_seeds.contains_key(win) && self.ledger_used() >= MAX_INTENT_RECORDS {
                continue;
            }
            self.pending_seeds.insert(win.clone(), seed);
        }
    }

    pub(crate) fn retain_pre_ready_complete(
        &mut self,
        live: &BTreeSet<WindowId>,
        held: &BTreeSet<WindowId>,
    ) {
        self.pending_intent
            .retain(|id, _| live.contains(id) || held.contains(id));
        self.pending_homes
            .retain(|id, _| live.contains(id) || held.contains(id));
        self.prepared_homes
            .retain(|id, _| live.contains(id) || held.contains(id));
        self.pending_seeds
            .retain(|id, _| live.contains(id) || held.contains(id));
        self.intent_conflicts
            .retain(|id| live.contains(id) || held.contains(id));
        self.restored_floats
            .retain(|id| live.contains(id) || held.contains(id));
        self.restored_sticky
            .retain(|id, _| live.contains(id) || held.contains(id));
        self.live_rule_only_sticky
            .retain(|id| live.contains(id) || held.contains(id));
        self.intent_admitted
            .retain(|id| live.contains(id) || held.contains(id));
        self.intent_sticky_blocks
            .retain(|id| live.contains(id) || held.contains(id));
        self.intent_desired
            .retain(|id, _| live.contains(id) || held.contains(id));
    }
}
