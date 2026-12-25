//! Fresh observation snapshot (`FreshHost`/`FreshWindow`), the diff
//! freshness gate, and the lifetime proof over fresh reads.

use super::super::world_capture::{CapturedWorld, OwnerInputs};
use super::super::{ObservedWindow, RetainedRow};
use super::native_ops::IntentStorage;
use crate::native_guards::WindowKey;
use crate::tiling::WindowFacts;
use std::collections::HashMap;
use tiler_core::geometry::Rect;
use tiler_core::world_report::WorldReplyV4;

/// Fresh offline window facts for one managed lifetime: the observation-time
/// baseline plus the shape of every fresh re-read through [`NativeOps`].
///
/// Each flag has a distinct native source, never a guessed duplicate:
/// - `key`/`token`: stable member identity and Engine token.
/// - `frame`: last proven frame (`None` = unreadable, never fabricated).
///   Retained maximized/fullscreen overlay rows ride their tile slot here
///   (allocation reasoning and home affinity), not the live maximized frame.
/// - `facts`: the raw native read (`None` = unproven; holds). Distinct from
///   `iconic`/`hidden`: `facts.minimized` is the native minimized bit while
///   `iconic` is the adapter minimized-omission classification; `facts.visible`
///   is native visibility while `hidden` is the adapter hide-ledger state.
/// - `output`/`workspace`: homing at observation time.
/// - `iconic`: adapter minimized omission or explicit minimized entry.
/// - `hidden`: adapter hide-ledger membership.
/// - `sticky`/`floating`: adapter intent lanes from the accepted capture
///   rows (float placement intent never authorizes tiled writes; only a
///   stable `frame_operation` token does). v4 carries no native sticky or
///   observed-workspace fact: `WindowFact.sticky` is `None` on Windows and
///   best-effort exclusion is core-owned, so no adapter fit fence exists.
/// - `live_tag`: live visible-membership tag; must equal the stored tag and
///   be nonempty, mirroring the production visible-lifetime gate.
#[derive(Debug, Clone)]
pub(in super::super) struct FreshWindow {
    pub(in super::super) key: WindowKey,
    pub(in super::super) token: String,
    pub(in super::super) frame: Option<Rect>,
    pub(in super::super) facts: Option<WindowFacts>,
    pub(in super::super) output: String,
    pub(in super::super) workspace: String,
    pub(in super::super) iconic: bool,
    pub(in super::super) hidden: bool,
    pub(in super::super) sticky: bool,
    pub(in super::super) floating: bool,
    pub(in super::super) live_tag: Option<String>,
}

/// Observation-time snapshot behind one diff pass, plus the stored
/// visible-membership tags the lifetime gate rechecks against and the live
/// output views. Logical workspace mapping is core-owned; the adapter
/// carries no binding table. Occupancy, visibility, and enumeration stay
/// live reads.
#[derive(Debug, Clone, Default)]
pub(in super::super) struct FreshHost {
    pub(in super::super) baseline: HashMap<String, FreshWindow>,
    /// Focused token in the capture that minted this pass (`""` = the
    /// capture positively saw no managed foreground). The positive-close
    /// lane compares live foreground against this cut baseline.
    pub(in super::super) focused_global: String,
    pub(in super::super) stored_tags: HashMap<String, String>,
    /// Live output views at observation time (`output -> logical workspace`
    /// echo), seeding proof re-reads. Empty when the adapter has no echoed
    /// view yet.
    pub(in super::super) views: HashMap<String, String>,
}

impl FreshHost {
    /// Source-first conversion over the accepted W1 capture boundary plus
    /// the real per-tick sources it was built from. See the module docs for
    /// the per-field sources. Takes the field-input seam (`OwnerInputs`),
    /// never the whole loop, so the runtime can hold the owner mutably
    /// alongside this read.
    pub(in super::super) fn from_sources(
        state: &OwnerInputs<'_>,
        observed: &[ObservedWindow],
        retained: &[RetainedRow],
        captured: &CapturedWorld,
    ) -> Self {
        let mut facts_of: HashMap<&str, WindowFacts> = HashMap::new();
        for window in observed {
            facts_of.insert(window.token.as_str(), window.facts);
        }
        for row in retained {
            if let Some(facts) = row.facts {
                facts_of.entry(row.token.as_str()).or_insert(facts);
            }
        }
        let mut stored_tags: HashMap<String, String> = HashMap::new();
        for (key, token) in state.member_tokens {
            if let Some(tag) = state.member_tags.get(key) {
                stored_tags.insert(token.clone(), tag.clone());
            }
        }
        let mut baseline: HashMap<String, FreshWindow> = HashMap::new();
        // Logical homing is reply-side: the capture carries screen
        // affinity plus truthful observed receipts. Baselines home to
        // the last proven receipt where capture freshly proved it
        // (never desire); unproven lifetimes hold with no workspace
        // claim so third-location checks never mistake an empty
        // preimage for an external move. Membership and frame writes
        // still gate on core Controlled scope rows plus fresh proof.
        for fact in &captured.windows {
            let token = fact.window.0.as_str();
            let Some(key) = state.member_tokens.iter().find_map(|(key, id)| {
                if id.as_str() == token {
                    Some(key)
                } else {
                    None
                }
            }) else {
                // No provable lifetime: unknown baselines hold.
                continue;
            };
            let hidden = state.hidden_claims.contains_key(key);
            let iconic = fact.minimized == Some(true) || state.minimized_omitted.contains(key);
            // Observation-time homing: the adapter's last applied receipt,
            // never a fresh desire (the core owns observed membership in
            // v4). A lifetime with no proven receipt keeps an empty
            // workspace claim so third-location checks never mistake an
            // unknown preimage for an external move.
            let (output, workspace) =
                state.applied_homing.get(token).cloned().unwrap_or_else(|| {
                    (
                        fact.output
                            .as_ref()
                            .map(|o| o.0.clone())
                            .unwrap_or_default(),
                        String::new(),
                    )
                });
            let intent = state.intent_storage.and_then(|map| map.get(key)).copied();
            baseline.insert(
                token.to_owned(),
                FreshWindow {
                    key: key.clone(),
                    token: token.to_owned(),
                    frame: fact.rect,
                    facts: facts_of.get(token).copied(),
                    output,
                    workspace,
                    iconic,
                    hidden,
                    sticky: intent.is_some_and(|s| s.sticky_prior.is_some()),
                    floating: intent.is_some_and(IntentStorage::is_floating),
                    live_tag: state.member_tags.get(key).cloned(),
                },
            );
        }
        // Observation-time views are the adapter's proven applied
        // receipts, never a fallback of desired views: empty means
        // unknown and retains pending flights.
        let views: HashMap<String, String> = state.applied_views.clone();
        Self {
            baseline,
            focused_global: captured.focused_global.clone(),
            stored_tags,
            views,
        }
    }
}

/// Freshness gate for one diff pass. Desired acceptance ([`Self::note_applied`])
/// is the core revision the sequencer applied; host results (per-property
/// read-back proof) are owned by the facade stats and raw attempt rows. The
/// two are never conflated: a duplicate revision (same number, already
/// applied) authorizes no setter.
#[derive(Debug, Clone)]
pub(in super::super) struct DiffGate {
    pub(in super::super) adapter: String,
    pub(in super::super) generation: String,
    pub(in super::super) current_obs: u64,
    pub(in super::super) last_rev: u64,
    pub(in super::super) has_accepted: bool,
}

impl DiffGate {
    pub(in super::super) fn fresh_reply(&self, reply: &WorldReplyV4) -> bool {
        reply.ready
            && reply.adapter_incarnation == self.adapter
            && reply.core_generation == self.generation
            && reply.based_on_observation_seq == self.current_obs
            && (!self.has_accepted || reply.state_revision > self.last_rev)
    }

    /// Record one sequencer-applied core revision as the desired baseline.
    /// Called by the owner after [`AckOutcome::Applied`](super::super::world_sequencer::AckOutcome::Applied);
    /// host application results never move this watermark.
    pub(in super::super) fn note_applied(&mut self, reply: &WorldReplyV4) {
        self.last_rev = reply.state_revision;
        self.has_accepted = true;
    }

    /// Generation reset: new core namespace, no carried ordering. Caller
    /// clears the generation-scoped [`HostDiff`] tables alongside.
    pub(in super::super) fn reset_generation(&mut self, generation: &str) {
        self.generation = generation.to_owned();
        self.current_obs = 0;
        self.last_rev = 0;
        self.has_accepted = false;
    }
}

pub(in super::super) fn lifetime_ok(fresh: &FreshWindow, stored: &HashMap<String, String>) -> bool {
    if fresh.key.hwnd == 0 || fresh.key.pid == 0 || fresh.key.creation.is_empty() {
        return false;
    }
    let Some(live) = fresh.live_tag.as_deref() else {
        return false;
    };
    if live.is_empty() {
        return false;
    }
    stored.get(&fresh.token).is_some_and(|tag| tag == live)
}
