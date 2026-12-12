//! Core-internal v4 presentation producer.
//!
//! [`WorldEngine::presentation_for_publish_v4`] builds the genuine staged
//! [`WorldPresentationV4`](crate::world_report::WorldPresentationV4)
//! directly from the staged v4 facts. No generic-over-report engine, no
//! v4-to-legacy ingress conversion.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::bounds::valid_carried_rect;
use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::session::DomainKey;
use crate::settings_catalog::{
    DEFAULT_CATALOG_BORDER_GAP, DEFAULT_CATALOG_BORDER_RADIUS, DEFAULT_CATALOG_BORDER_WIDTH,
    DEFAULT_CATALOG_UNDERLAY_EXTENSION, FIELD_BORDER_ENABLED, FIELD_BORDER_GAP,
    FIELD_BORDER_RADIUS, FIELD_BORDER_WIDTH, FIELD_UNDERLAY_ENABLED, FIELD_UNDERLAY_EXTENSION,
};
use crate::settings_state::EffectiveSetting;
use crate::visual::{group_underlay_effective_extension, group_underlay_outer_rect_px};
use crate::world_engine::WorldEngine;
use crate::world_presentation::{
    GroupHideReason, PagerScreen, PagerWindow, PagerWorkspace, PresentationUnderlay,
    PresentationUnderlayFound, pager_workspace_label,
};
use crate::world_report::{
    BorderHideReasonV4, BorderPresentationV4, CommandRejectKind, HoldReason, PresentationIngressV4,
    PresentationRowV4, RenderTarget, RendererInput, WorldPresentationV4,
};

impl WorldTransaction<'_> {
    fn style_bool_v4(&self, field: &str, default: bool) -> bool {
        match self.connection.settings.effective.get(field) {
            Some(EffectiveSetting::Bool(value)) => *value,
            _ => default,
        }
    }

    fn style_float_v4(&self, field: &str, default: f64) -> f64 {
        match self.connection.settings.effective.get(field) {
            Some(EffectiveSetting::Float(value)) => *value,
            _ => default,
        }
    }

    /// Observed foreground output: the raw `foregroundOut` lane when it
    /// agrees with the staged fact affinity, else fail closed. `None` on
    /// genuine contradiction (both present and different), on missing
    /// output, or on empty foreground.
    fn presentation_fg_out_v4(&self, ingress: &PresentationIngressV4) -> Option<OutputId> {
        let raw = ingress.foreground_out.clone();
        let fact_out = if ingress.foreground.is_empty() {
            None
        } else {
            self.world
                .staged
                .facts
                .get(&WindowId(ingress.foreground.clone()))
                .and_then(|fact| fact.output.clone())
        };
        match (raw, fact_out) {
            (None, None) => None,
            (Some(raw), None) => Some(raw),
            (None, Some(fact)) => Some(fact),
            (Some(raw), Some(fact)) if raw == fact => Some(raw),
            (Some(_), Some(_)) => None,
        }
    }

    /// Effective foreground maximize verdict (v4).
    ///
    /// Native route (`caps.maximize`): the verbatim ingress lane, where
    /// `None` stays unknown and fail-closes downstream. Composed route:
    /// there is no native support so native null is valid and the verdict
    /// is the owned `composed_maximized` bit; a non-null native claim is
    /// conflicting input and fail-closes as unknown (row grading owns the
    /// hold; the producer never fabricates a bool).
    fn effective_maximized_v4(&self, ingress: &PresentationIngressV4) -> Option<bool> {
        if self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.maximize)
        {
            return ingress.foreground_maximized;
        }
        if ingress.foreground_maximized.is_some() {
            return None;
        }
        if ingress.foreground.is_empty() {
            return None;
        }
        Some(
            self.world
                .runtime
                .composed_maximized
                .contains(&WindowId(ingress.foreground.clone())),
        )
    }

    fn presentation_scale_v4(&self, output: &OutputId) -> Option<f64> {
        self.world
            .staged
            .screens
            .iter()
            .find(|screen| &screen.output == output)
            .map(|screen| screen.scale)
    }

    /// Narrow presentation style hold for the staged foreground output:
    /// `Some` when the valid ingress names a foreground whose scaled style
    /// is unrepresentable (non-finite, overflow, or above the existing
    /// [`crate::world_report::MAX_PRESENTATION_STYLE_PX`] cap). Internal
    /// signal only: sub-7 assembly must apply the [`HoldReason::Unreadable`]
    /// hold before publication. No wire lane is minted here.
    pub(crate) fn presentation_style_hold_v4(&self) -> Option<(OutputId, HoldReason)> {
        let ingress = match &self.world.staged.presentation_v4 {
            Some(PresentationRowV4::Valid(ingress)) => ingress,
            _ => return None,
        };
        if ingress.foreground.is_empty() {
            return None;
        }
        let output = self.presentation_fg_out_v4(ingress)?;
        let scale = self.presentation_scale_v4(&output)?;
        let width_logical = self.style_float_v4(FIELD_BORDER_WIDTH, DEFAULT_CATALOG_BORDER_WIDTH);
        let gap_logical = self.style_float_v4(FIELD_BORDER_GAP, DEFAULT_CATALOG_BORDER_GAP);
        let radius_logical =
            self.style_float_v4(FIELD_BORDER_RADIUS, DEFAULT_CATALOG_BORDER_RADIUS);
        let extension_logical =
            self.style_float_v4(FIELD_UNDERLAY_EXTENSION, DEFAULT_CATALOG_UNDERLAY_EXTENSION);
        let width = WorldEngine::scale_float_once(width_logical, scale);
        let gap = WorldEngine::scale_float_once(gap_logical, scale);
        let radius = WorldEngine::scale_float_once(radius_logical, scale);
        let extension = WorldEngine::scale_float_once(
            group_underlay_effective_extension(extension_logical, width_logical),
            scale,
        );
        if width.is_none() || gap.is_none() || radius.is_none() || extension.is_none() {
            return Some((output, HoldReason::Unreadable));
        }
        let (Some(gap), Some(width)) = (gap, width) else {
            return Some((output, HoldReason::Unreadable));
        };
        if gap.checked_add(width).is_none() {
            return Some((output, HoldReason::Unreadable));
        }
        None
    }

    /// Unconditional neutral focused-fullscreen suspension verdict (v4).
    pub(crate) fn focused_fullscreen_suspended_output_v4(&self) -> Option<OutputId> {
        let focus = self.world.staged.observation.focused_global.clone();
        if focus.is_empty() {
            return None;
        }
        if let Some(fact) = self.world.staged.facts.get(&WindowId(focus.clone())) {
            if fact.fullscreen != Some(true) {
                return None;
            }
            match &self.world.staged.presentation_v4 {
                Some(PresentationRowV4::Valid(ingress)) if ingress.foreground == focus => {
                    // Truthful fact output wins: a raw/staged out conflict
                    // fail-closes the border/style path only, never the
                    // unconditional fullscreen pager suspension.
                    if let Some(output) = fact.output.clone() {
                        return Some(output);
                    }
                    return self.presentation_fg_out_v4(ingress);
                }
                _ => return fact.output.clone(),
            }
        }
        if let Some(PresentationRowV4::Valid(ingress)) = &self.world.staged.presentation_v4
            && ingress.foreground == focus
            && ingress.foreground_fullscreen == Some(true)
        {
            return ingress.foreground_out.clone();
        }
        None
    }

    fn hidden_border_v4(reason: Option<BorderHideReasonV4>) -> BorderPresentationV4 {
        BorderPresentationV4 {
            visible: false,
            reason,
            subject: None,
            outsets: None,
            width: None,
            radius: None,
            witness: None,
        }
    }

    #[must_use]
    pub(crate) fn presentation_border_v4(
        &self,
        ingress: &PresentationIngressV4,
        suspended: Option<&OutputId>,
    ) -> BorderPresentationV4 {
        if let Some(output) = suspended
            && !ingress.foreground.is_empty()
            && self.presentation_fg_out_v4(ingress).as_ref() == Some(output)
        {
            return Self::hidden_border_v4(Some(BorderHideReasonV4::Suspended));
        }
        if !self.style_bool_v4(FIELD_BORDER_ENABLED, true) {
            return Self::hidden_border_v4(Some(BorderHideReasonV4::Disabled));
        }
        if ingress.foreground.is_empty() {
            return Self::hidden_border_v4(Some(BorderHideReasonV4::NoTarget));
        }
        if ingress.foreground_minimized == Some(true) {
            return Self::hidden_border_v4(Some(BorderHideReasonV4::Minimized));
        }
        if ingress.foreground_fullscreen == Some(true) {
            return Self::hidden_border_v4(Some(BorderHideReasonV4::Fullscreen));
        }
        let effective_maximized = self.effective_maximized_v4(ingress);
        if effective_maximized == Some(true) {
            return Self::hidden_border_v4(Some(BorderHideReasonV4::Maximized));
        }
        if ingress.foreground_host_hidden == Some(true) {
            return Self::hidden_border_v4(Some(BorderHideReasonV4::HostHidden));
        }
        if ingress.foreground_hidden_workspace == Some(true) {
            return Self::hidden_border_v4(Some(BorderHideReasonV4::HiddenWorkspace));
        }
        if ingress.foreground_minimized.is_none()
            || effective_maximized.is_none()
            || ingress.foreground_fullscreen.is_none()
            || ingress.foreground_host_hidden.is_none()
            || ingress.foreground_hidden_workspace.is_none()
        {
            return Self::hidden_border_v4(None);
        }
        let foreground = WindowId(ingress.foreground.clone());
        match self.world.staged.derived.get(&foreground) {
            Some(classified) if classified.border_only => {
                return Self::hidden_border_v4(Some(BorderHideReasonV4::Shell));
            }
            Some(_) => {}
            None => return Self::hidden_border_v4(None),
        }
        let joined = ingress.witness.as_ref().is_some_and(|witness| {
            witness.win.0 == ingress.foreground && witness.foreground.0 == ingress.foreground
        });
        if !joined {
            return Self::hidden_border_v4(None);
        }
        if ingress.foreground_frame.is_none() {
            return Self::hidden_border_v4(Some(BorderHideReasonV4::NoTarget));
        }
        let scale = self
            .presentation_fg_out_v4(ingress)
            .and_then(|output| self.presentation_scale_v4(&output));
        let Some(scale) = scale else {
            return Self::hidden_border_v4(None);
        };
        let width = WorldEngine::scale_float_once(
            self.style_float_v4(FIELD_BORDER_WIDTH, DEFAULT_CATALOG_BORDER_WIDTH),
            scale,
        );
        let radius = WorldEngine::scale_float_once(
            self.style_float_v4(FIELD_BORDER_RADIUS, DEFAULT_CATALOG_BORDER_RADIUS),
            scale,
        );
        let gap = WorldEngine::scale_float_once(
            self.style_float_v4(FIELD_BORDER_GAP, DEFAULT_CATALOG_BORDER_GAP),
            scale,
        );
        let (Some(width), Some(radius), Some(gap)) = (width, radius, gap) else {
            return Self::hidden_border_v4(None);
        };
        if width <= 0 || radius < 0 || gap < 0 {
            return Self::hidden_border_v4(None);
        }
        let Some(outset) = gap.checked_add(width) else {
            return Self::hidden_border_v4(None);
        };
        BorderPresentationV4 {
            visible: true,
            reason: None,
            subject: Some(foreground),
            outsets: Some([outset, outset, outset, outset]),
            width: Some(width),
            radius: Some(radius),
            witness: ingress.witness.clone(),
        }
    }

    #[must_use]
    pub(crate) fn presentation_underlay_v4(
        &self,
        ingress: &PresentationIngressV4,
        suspended: Option<&OutputId>,
    ) -> PresentationUnderlay {
        if let Some(output) = suspended
            && !ingress.foreground.is_empty()
            && self.presentation_fg_out_v4(ingress).as_ref() == Some(output)
        {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::Suspended,
            };
        }
        if !self.style_bool_v4(FIELD_UNDERLAY_ENABLED, true) {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::Disabled,
            };
        }
        if ingress.foreground.is_empty() {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::NoGroup,
            };
        }
        let foreground = WindowId(ingress.foreground.clone());
        let move_active =
            !ingress.move_window.is_empty() && ingress.move_window == ingress.foreground;
        if !(ingress.chord_held || move_active) {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::Idle,
            };
        }
        if ingress.foreground_minimized == Some(true) {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::Minimized,
            };
        }
        let effective_maximized = self.effective_maximized_v4(ingress);
        if effective_maximized == Some(true) {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::Maximized,
            };
        }
        if ingress.foreground_fullscreen == Some(true) {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::Fullscreen,
            };
        }
        if ingress.foreground_minimized.is_none()
            || effective_maximized.is_none()
            || ingress.foreground_fullscreen.is_none()
        {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::NoGroup,
            };
        }
        let Some(home) = self.core_homing(&foreground) else {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::Floating,
            };
        };
        if self.world.workspace.is_floating(&home) {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::Floating,
            };
        }
        if self
            .world
            .workspace
            .members
            .get(&foreground)
            .is_some_and(|state| state.floating)
        {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::Floating,
            };
        }
        if !self.world.layout.contains_domain(&home) {
            return PresentationUnderlay::Hidden {
                base_revision: None,
                reason: GroupHideReason::NoGroup,
            };
        }
        let base = self.world.layout.accepted_revision(&home);
        let hidden = |reason| PresentationUnderlay::Hidden {
            base_revision: Some(base),
            reason,
        };
        if self.world.hold_reasons.contains_key(&home) {
            return hidden(GroupHideReason::Pending);
        }
        if self
            .world
            .settlement
            .retained
            .iter()
            .any(|transfer| match &transfer.target.kind {
                crate::world_report::TransferKind::Window(window) => window == &foreground,
                crate::world_report::TransferKind::View
                | crate::world_report::TransferKind::Migration => false,
            })
        {
            return hidden(GroupHideReason::Pending);
        }
        let (focus_leaf, group) =
            match self
                .world
                .layout
                .describe_active_group(&home, &foreground, || {
                    let staged_windows: Vec<crate::seed::EngineWindow> = self
                        .world
                        .staged
                        .domains
                        .iter()
                        .find(|domain| domain.key == home)
                        .map(|domain| self.shielded_windows(&home, &domain.windows))
                        .unwrap_or_default();
                    staged_windows
                        .into_iter()
                        .map(|entry| (entry.window, entry.hints))
                        .collect()
                }) {
                Ok(found) => found,
                Err(reason) => return hidden(reason),
            };
        let scale = self
            .presentation_fg_out_v4(ingress)
            .and_then(|output| self.presentation_scale_v4(&output));
        let Some(scale) = scale else {
            return hidden(GroupHideReason::NoGroup);
        };
        let gap = WorldEngine::scale_float_once(
            self.style_float_v4(FIELD_BORDER_GAP, DEFAULT_CATALOG_BORDER_GAP),
            scale,
        );
        let width_logical = self.style_float_v4(FIELD_BORDER_WIDTH, DEFAULT_CATALOG_BORDER_WIDTH);
        let width = WorldEngine::scale_float_once(width_logical, scale);
        let (Some(gap), Some(width)) = (gap, width) else {
            return hidden(GroupHideReason::NoGroup);
        };
        if gap < 0 || width < 0 {
            return hidden(GroupHideReason::NoGroup);
        }
        let extension_logical =
            self.style_float_v4(FIELD_UNDERLAY_EXTENSION, DEFAULT_CATALOG_UNDERLAY_EXTENSION);
        let extension = WorldEngine::scale_float_once(
            group_underlay_effective_extension(extension_logical, width_logical),
            scale,
        );
        let Some(extension) = extension else {
            return hidden(GroupHideReason::NoGroup);
        };
        let Some(outer) = group_underlay_outer_rect_px(group.bounds, gap, width, extension)
            .filter(|rect| valid_carried_rect(rect.x, rect.y, rect.w, rect.h))
        else {
            return hidden(GroupHideReason::Unrepresentable);
        };
        PresentationUnderlay::Found(PresentationUnderlayFound {
            base_revision: base,
            home,
            group: group.group,
            focused_leaf: focus_leaf,
            focused_window: foreground,
            members: group.members,
            union_rect: group.bounds,
            outer_rect: outer,
        })
    }

    /// Positively identified detached member: the staged fact carries the
    /// typed detached surface. An absent, held, or off-Space fact is not
    /// positive evidence of detachment.
    fn detached_member_v4(&self, window: &WindowId) -> bool {
        self.world
            .staged
            .facts
            .get(window)
            .is_some_and(|fact| fact.detached_surface.is_some())
    }

    fn departed_v4(&self, window: &WindowId) -> bool {
        if self.world.staged.closes.contains(window) {
            return true;
        }
        if !self.world.staged.observation.inventory_complete {
            return false;
        }
        if self
            .world
            .staged
            .observation
            .raw_windows
            .iter()
            .any(|fact| &fact.window == window)
        {
            return false;
        }
        if self
            .world
            .staged
            .held_windows
            .iter()
            .any(|held| &held.window == window)
        {
            return false;
        }
        true
    }

    /// Retain v4 pager facts from the currently staged observation and
    /// presentation row. Reads `staged` only, never a caller report copy.
    pub(crate) fn retain_pager_presentation_v4(&mut self) {
        let (fresh_order, fresh_frames) = match &self.world.staged.presentation_v4 {
            Some(PresentationRowV4::Valid(ingress)) => (
                ingress.pager_order.clone(),
                ingress
                    .pager_frames
                    .iter()
                    .filter_map(|row| row.live.map(|rect| (row.window.clone(), rect)))
                    .collect::<Vec<_>>(),
            ),
            _ => (Vec::new(), Vec::new()),
        };
        let mut roster: BTreeSet<WindowId> = self.world.workspace.members.keys().cloned().collect();
        roster.extend(fresh_order.iter().cloned());
        for (window, _) in &fresh_frames {
            roster.insert(window.clone());
        }
        roster.extend(
            self.world
                .staged
                .observation
                .raw_windows
                .iter()
                .map(|fact| fact.window.clone()),
        );
        roster.extend(
            self.world
                .staged
                .held_windows
                .iter()
                .map(|held| held.window.clone()),
        );
        roster.retain(|window| !self.departed_v4(window));
        let mut seen: BTreeSet<WindowId> = BTreeSet::new();
        let mut next: Vec<WindowId> = Vec::with_capacity(roster.len());
        for window in &fresh_order {
            if roster.contains(window) && seen.insert(window.clone()) {
                next.push(window.clone());
            }
        }
        for window in self.world.presentation.order_v4.clone() {
            if roster.contains(&window) && seen.insert(window.clone()) {
                next.push(window.clone());
            }
        }
        for window in &roster {
            if seen.insert(window.clone()) {
                next.push(window.clone());
            }
        }
        self.world.presentation.order_v4 = next;
        let mut fresh: BTreeMap<WindowId, Rect> = BTreeMap::new();
        for (window, rect) in fresh_frames {
            // A detached surface's frame is fullscreen geometry, never a
            // Desktop miniature. Caching it would leak after the cover
            // clears when a later observation omits the fresh source.
            if roster.contains(&window) && !self.detached_member_v4(&window) {
                fresh.entry(window).or_insert(rect);
            }
        }
        for (window, rect) in fresh {
            self.world.presentation.live_v4.insert(window, rect);
        }
        let departed: Vec<WindowId> = self
            .world
            .presentation
            .live_v4
            .keys()
            .filter(|window| !roster.contains(*window))
            .cloned()
            .collect();
        for window in departed {
            self.world.presentation.live_v4.remove(&window);
        }
        let raw_focus = self.world.staged.observation.focused_global.clone();
        self.world.presentation.focused_v4 = if raw_focus.is_empty() {
            None
        } else {
            let window = WindowId(raw_focus);
            if self.departed_v4(&window) {
                None
            } else {
                Some(window)
            }
        };
    }

    fn pager_frame_v4(&self, window: &WindowId) -> Option<Rect> {
        if !self.world.workspace.members.contains_key(window) {
            return None;
        }
        self.world.presentation.live_v4.get(window).copied()
    }

    #[must_use]
    pub(crate) fn presentation_pager_v4(&self, suspended: Option<&OutputId>) -> Vec<PagerScreen> {
        let focused_home = self
            .world
            .presentation
            .focused_v4
            .as_ref()
            .and_then(|window| self.adapter_homing(window));
        let non_overlay_pager = self.connection.non_overlay_pager();
        let detached_view = self.connection.detached_fullscreen_view();
        let native = &self.world.staged.observation.native;
        let mut screens = Vec::new();
        let mut order = None;
        for output in self.logical_outputs() {
            let suspended_here = suspended.is_some_and(|suspended| suspended.0 == output);
            // A non-overlay pager may keep the covered output's ring
            // addressable; every other host omits the screen entirely.
            if suspended_here && !non_overlay_pager {
                continue;
            }
            let ring = self.logical_ring(&output);
            let marked = self.trailing_marked_id(&output);
            // Detached currency covers the Desktop without replacing its
            // ring entry. It never marks a Desktop row current.
            let detached = detached_view
                && native
                    .iter()
                    .any(|row| row.output.0 == output && row.detached_current.is_some());
            let current_id = if detached {
                None
            } else {
                self.logical_view(&output)
                    .filter(|view| ring.iter().any(|id| id == view))
                    .or_else(|| ring.first().cloned())
            };
            let mut workspaces = Vec::with_capacity(ring.len());
            for (index, id) in ring.iter().enumerate() {
                let (occupied, windows) = if suspended_here || detached {
                    // Retain only the selectable logical ring, not window
                    // render content, under focused fullscreen or while a
                    // detached surface covers the Desktop on another
                    // display. Detached cover also hides readable
                    // non-detached siblings and omitted detached members
                    // that would otherwise repaint from the retained frame.
                    let occupied = self.world.workspace.members.values().any(|member| {
                        member.home.output.0 == output && member.home.workspace.0 == *id
                    });
                    (occupied, Vec::new())
                } else {
                    let order: &BTreeSet<&WindowId> = order
                        .get_or_insert_with(|| self.world.presentation.order_v4.iter().collect());
                    let homed = self.logical_members(&output, id);
                    let ordered = homed
                        .iter()
                        .filter(|window| !order.contains(*window))
                        .chain(
                            self.world
                                .presentation
                                .order_v4
                                .iter()
                                .filter(|window| homed.contains(window))
                                .rev(),
                        );
                    let windows = ordered
                        // A window on a detached surface is never a Desktop
                        // miniature, focused or not.
                        .filter(|window| !self.detached_member_v4(window))
                        .filter_map(|window| {
                            self.pager_frame_v4(window).map(|frame| PagerWindow {
                                window: window.clone(),
                                frame,
                            })
                        })
                        .collect();
                    (!homed.is_empty(), windows)
                };
                let ordinal = index as u32 + 1;
                let current = current_id.as_deref() == Some(id.as_str());
                let trailing = marked.as_deref() == Some(id.as_str());
                workspaces.push(PagerWorkspace {
                    id: id.clone(),
                    ordinal,
                    label: pager_workspace_label(ordinal),
                    current,
                    occupied,
                    trailing,
                    // A fullscreen surface covers this ring; it never carries
                    // the focused-workspace flag.
                    contains_focused: !suspended_here
                        && current
                        && focused_home.as_ref().is_some_and(
                            |(focused_output, focused_workspace)| {
                                focused_output == &output && focused_workspace == id
                            },
                        ),
                    windows,
                });
            }
            screens.push(PagerScreen {
                output,
                workspaces,
                detached: Vec::new(),
            });
        }
        screens
    }

    #[must_use]
    pub(crate) fn presentation_for_publish_v4(&self) -> WorldPresentationV4 {
        let suspended_output = self.focused_fullscreen_suspended_output_v4();
        let pager = self.presentation_pager_v4(suspended_output.as_ref());
        match &self.world.staged.presentation_v4 {
            Some(PresentationRowV4::Valid(ingress)) => WorldPresentationV4 {
                foreground: ingress.foreground.clone(),
                rev: 0,
                border: self.presentation_border_v4(ingress, suspended_output.as_ref()),
                underlay: self.presentation_underlay_v4(ingress, suspended_output.as_ref()),
                suspended_output,
                pager,
            },
            _ => WorldPresentationV4 {
                foreground: String::new(),
                rev: 0,
                suspended_output,
                border: Self::hidden_border_v4(None),
                underlay: PresentationUnderlay::Hidden {
                    base_revision: None,
                    reason: GroupHideReason::NoGroup,
                },
                pager,
            },
        }
    }

    /// Validate one staged v4 renderer input against current core
    /// identity/home state (sub-7 command-handling gate, not a publish
    /// hold). `latest_published_presentation_rev` is the latest PUBLISHED
    /// presentation revision passed explicitly by the caller (sub-7 wires
    /// the stamp and dispatch); the staged v4 producer revision stays a
    /// placeholder and is never read here. `None` input is valid (an
    /// ordinary command carries no renderer row). A drawn revision newer
    /// than the latest published refuses as
    /// [`CommandRejectKind::StaleRenderTarget`] even for an otherwise
    /// exact row; older/equal rows proceed to the row check. Row equality
    /// is identity only: a workspace is valid iff its id currently
    /// belongs on the output, a window iff the exact lifetime is homed
    /// there, a group iff the exact group id exists in the live session
    /// tree there. No ordinal, trailing, binding, label, occupancy, or
    /// member comparison, and no rendered-row history. Returns `None`
    /// when valid, otherwise the rejection kind.
    pub(crate) fn validate_renderer_input_v4(
        &self,
        input: Option<&RendererInput>,
        latest_published_presentation_rev: u64,
    ) -> Option<CommandRejectKind> {
        let input = input?;
        if input.rev > latest_published_presentation_rev {
            return Some(CommandRejectKind::StaleRenderTarget);
        }
        let valid = match &input.target {
            RenderTarget::Workspace { out, ws } => self.known_workspace(out, &ws.0),
            RenderTarget::Window { out, ws, win } => self
                .core_homing(win)
                .is_some_and(|home| home.output == *out && home.workspace == *ws),
            RenderTarget::Group { out, ws, group } => {
                if !self.known_workspace(out, &ws.0) {
                    return Some(CommandRejectKind::StaleRenderTarget);
                }
                let key = DomainKey {
                    output: out.clone(),
                    workspace: ws.clone(),
                };
                self.world.layout.has_group(&key, group)
            }
        };
        if valid {
            None
        } else {
            Some(CommandRejectKind::StaleRenderTarget)
        }
    }
}
