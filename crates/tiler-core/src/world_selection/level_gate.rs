//! Shared level-triggered visibility gate: the single eligibility
//! and controlled-gate rule behind `decorate_level_visibility`
//! publication and remembered-focus showability, so the two lanes
//! cannot drift. Also owns the remembered-focus showability rule
//! (its level-lane arm is this gate; its combined-switch arm is the
//! non-level suppression case).

use std::collections::BTreeSet;

use crate::directional::WindowId;
use crate::session::DomainKey;
use crate::world_transaction::WorldTransaction;

/// One level-lane decision for a window homed at `home`.
pub(crate) struct LevelLaneDecision {
    /// Native-owned, broken transient root, sticky root subject, or
    /// excluded: the window diverts to the release lane.
    pub ineligible: bool,
    /// Every safety gate passes: a published target carries
    /// Controlled authority (a `Hold` target is never actuated).
    pub controlled: bool,
    /// Our own suppression still hides the window (owned and
    /// factually invisible): the release lane may show it.
    pub release_ready: bool,
    /// The home is its output's current view right now.
    pub shown_now: bool,
    /// Minimisation withheld control: the staged fact knows the
    /// window minimised and the lane is not state-neutral (under
    /// state-neutral suppression the fact is relaxed, so it can
    /// never be the cause a hold names).
    pub minimized_known: bool,
}

impl WorldTransaction<'_> {
    /// The shared level-lane gate for one homed window. `None` when
    /// the lane cannot publish at all: no staged fact, suppression
    /// unavailable, an unreadable visibility pair, or an unknown
    /// current view for the home output.
    pub(crate) fn level_lane_decision(
        &self,
        window: &WindowId,
        home: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Option<LevelLaneDecision> {
        let fact = self.world.staged.facts.get(window)?;
        if fact.suppression_available != Some(true) {
            return None;
        }
        if fact.visibility.visible.is_none() || fact.visibility.suppression_owned.is_none() {
            return None;
        }
        let current_view = self.effective_view(&home.output)?;
        // Ineligibility reasons (native-owned, broken transient
        // root, sticky root subject, excluded) divert to the
        // release lane instead of simply skipping the window.
        let mut ineligible = fact.owned == Some(true);
        let sticky_subject = match self.transient_root(window) {
            crate::world_members::TransientRoot::Broken => {
                ineligible = true;
                window.clone()
            }
            crate::world_members::TransientRoot::Root(root) => root,
            crate::world_members::TransientRoot::NotTransient => window.clone(),
        };
        if self.derived_for(&sticky_subject).sticky {
            ineligible = true;
        }
        let derived = self.derived_for(window);
        if self.is_excluded_window(window) || derived.excluded || derived.own_excluded {
            ineligible = true;
        }
        let release_ready = fact.visibility.suppression_owned == Some(true)
            && fact.visibility.visible == Some(false);
        let caps_ok = self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.window_suppression);
        let state_neutral = self.connection.state_neutral_suppression();
        let mut controlled = caps_ok
            && self.visibility_safety_gates(window, home, held_scopes)
            && (self.world.engine_knows_window_any(window)
                || self.world.workspace.members.contains_key(window));
        let owned_supported = self.connection.capabilities().is_none_or(|caps| {
            !caps
                .unavailable_facts
                .contains(&crate::connection::FactName::Owned)
        });
        if owned_supported && fact.owned.is_none() {
            controlled = false;
        }
        if !state_neutral && (fact.minimized != Some(false) || fact.host_hidden != Some(false)) {
            controlled = false;
        }
        if !state_neutral
            && (derived.hidden || derived.overlay_fullscreen || derived.overlay_maximized)
        {
            controlled = false;
        }
        Some(LevelLaneDecision {
            ineligible,
            controlled,
            release_ready,
            shown_now: current_view == home.workspace.0,
            minimized_known: !state_neutral && fact.minimized == Some(true),
        })
    }

    /// Shared visibility safety gates for the selection, level-lane,
    /// and remembered-focus lanes: inventory completeness, gesture
    /// barrier, held scope/window, domain readability, derived hold,
    /// readable suppression facts, and (off state-neutral hosts) the
    /// fullscreen/maximized fact gates. Lane-specific gates (view
    /// polarity, homing currency, ownership readability, provenance)
    /// stay with each caller.
    pub(crate) fn visibility_safety_gates(
        &self,
        window: &WindowId,
        home: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        if !self.world.staged.observation.inventory_complete
            || self.world.staged.gesture_barrier
            || held_scopes.contains(home)
            || self.is_held_window(window)
            || self.derived_for(window).hold
        {
            return false;
        }
        if !self
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.key == *home && domain.readable)
        {
            return false;
        }
        let Some(fact) = self.world.staged.facts.get(window) else {
            return false;
        };
        if fact.suppression_available != Some(true)
            || fact.visibility.visible.is_none()
            || fact.visibility.suppression_owned.is_none()
        {
            return false;
        }
        if !self.connection.state_neutral_suppression() {
            if fact.fullscreen != Some(false) {
                return false;
            }
            let maximize_supported = self
                .connection
                .capabilities()
                .is_some_and(|caps| caps.maximize);
            if maximize_supported && fact.maximized != Some(false) {
                return false;
            }
        }
        true
    }

    /// Whether this reply will show one suppression-restored member
    /// homed at `home`: the showability rule for remembered focus.
    /// The level lane is [`Self::level_lane_decision`] (including
    /// its release lane); the combined-switch case covers non-level
    /// suppression hosts (Windows): a view switch this reply reveals
    /// entering members natively, so a restored member with readable
    /// suppression/visibility facts and readable ownership is
    /// showable only when the caller actually switches the view.
    /// Callers that do not switch (unchanged-view click) get the
    /// level lane only. Host-owned hosts reveal through the native
    /// desktop switch and keep the carrier rule unchanged. A
    /// known-minimised window is never showable (D9), and unreadable
    /// suppression or visibility facts withhold the grant.
    pub(crate) fn remembered_focus_showable(
        &self,
        window: &WindowId,
        home: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
        switches_view: bool,
    ) -> bool {
        let Some(fact) = self.world.staged.facts.get(window) else {
            return false;
        };
        if fact.minimized == Some(true)
            || held_scopes.contains(home)
            || self.is_held_window(window)
            || self.is_excluded_window(window)
            || self.effective_view(&home.output).is_none()
        {
            return false;
        }
        if self.connection.host_owned_workspace_domains() {
            return true;
        }
        if fact.suppression_available != Some(true)
            || fact.visibility.visible.is_none()
            || fact.visibility.suppression_owned.is_none()
        {
            return false;
        }
        let derived = self.derived_for(window);
        if derived.excluded || derived.own_excluded {
            return false;
        }
        if self.connection.level_triggered_visibility() {
            let Some(decision) = self.level_lane_decision(window, home, held_scopes) else {
                return false;
            };
            if decision.ineligible {
                // Release lane: only a window our own suppression
                // still hides can be shown by this reply.
                return decision.release_ready && decision.controlled;
            }
            if !switches_view && !decision.shown_now {
                // The level lane would publish shown:false off-view.
                return false;
            }
            decision.controlled
        } else if self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.window_suppression)
        {
            // Combined-switch lane: only a reply that switches the
            // view reveals the restored member. Readable ownership
            // and a non-broken transient root still gate, mirroring
            // the route-eligibility readability preimage; the cloaked
            // (host-hidden) state itself is what the switch reveals.
            if !switches_view {
                return false;
            }
            if !self.visibility_safety_gates(window, home, held_scopes) {
                return false;
            }
            // Same showability the selection lane publishes: off
            // state-neutral hosts the window must read explicitly
            // not minimised and not host-hidden (a DWM-cloaked window
            // is not what our SW_HIDE suppression shows; unknown
            // never defaults safe).
            if !self.connection.state_neutral_suppression()
                && (fact.minimized != Some(false) || fact.host_hidden != Some(false))
            {
                return false;
            }
            let owned_supported = self.connection.capabilities().is_none_or(|caps| {
                !caps
                    .unavailable_facts
                    .contains(&crate::connection::FactName::Owned)
            });
            if owned_supported && fact.owned != Some(false) {
                return false;
            }
            if !owned_supported && fact.owned == Some(true) {
                return false;
            }
            !matches!(
                self.transient_root(window),
                crate::world_members::TransientRoot::Broken
            )
        } else {
            false
        }
    }
}
