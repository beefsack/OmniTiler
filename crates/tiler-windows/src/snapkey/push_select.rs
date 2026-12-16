#![forbid(unsafe_code)]
use super::chords::index_direction;
use super::intents::GArm;
use super::*;

use tiler_core::shortcuts::ActionId;

impl SnapClassify {
    /// Owned-chord dispatch for [`SnapClassify::push`]: `hold_slot` is the
    /// down-time canonical key the compiled route pinned and `action` its
    /// core action. Every arm is already validated by the bindings lookup
    /// that opened (or repeats) the hold, so family bodies only pair slots,
    /// pin ops, and ride the gate. Repeats dispatch only while `route_live`
    /// still resolves the physical chord to the pinned route.
    pub(super) fn push_owned(
        &mut self,
        hold_slot: u32,
        action: ActionId,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        match action {
            a if (ActionId::FocusLeft..=ActionId::FocusRight).contains(&a)
                || (ActionId::MoveLeft..=ActionId::MoveRight).contains(&a) => {}
            a if (ActionId::ResizeGrowLeft..=ActionId::ResizeGrowRight).contains(&a)
                || (ActionId::ResizeShrinkLeft..=ActionId::ResizeShrinkRight).contains(&a) =>
            {
                let mode =
                    if (ActionId::ResizeGrowLeft..=ActionId::ResizeGrowRight).contains(&action) {
                        ResizeMode::Outwards
                    } else {
                        ResizeMode::Inwards
                    };
                return self.push_resize(hold_slot, mode, is_up, foreground, route_live);
            }
            a if (ActionId::WorkspaceSelect1..=ActionId::WorkspaceSelectTrailing).contains(&a) => {
                return self.push_digit(
                    hold_slot,
                    WorkspaceOp::Select,
                    true,
                    is_up,
                    foreground,
                    route_live,
                );
            }
            a if (ActionId::WorkspaceSend1..=ActionId::WorkspaceSendTrailing).contains(&a) => {
                return self.push_digit(
                    hold_slot,
                    WorkspaceOp::Send,
                    true,
                    is_up,
                    foreground,
                    route_live,
                );
            }
            a if (ActionId::WorkspaceStay1..=ActionId::WorkspaceStayTrailing).contains(&a) => {
                return self.push_digit(
                    hold_slot,
                    WorkspaceOp::Send,
                    false,
                    is_up,
                    foreground,
                    route_live,
                );
            }
            ActionId::WorkspaceSendPrev => {
                return self.push_relative_send(hold_slot, -1, true, is_up, foreground, route_live);
            }
            ActionId::WorkspaceSendNext => {
                return self.push_relative_send(hold_slot, 1, true, is_up, foreground, route_live);
            }
            ActionId::WorkspaceStayPrev => {
                return self
                    .push_relative_send(hold_slot, -1, false, is_up, foreground, route_live);
            }
            ActionId::WorkspaceStayNext => {
                return self.push_relative_send(hold_slot, 1, false, is_up, foreground, route_live);
            }
            a if (ActionId::SendOutputLeft..=ActionId::SendOutputRight).contains(&a) => {
                return self.push_output(hold_slot, true, is_up, foreground, route_live);
            }
            a if (ActionId::SendOutputLeftStay..=ActionId::SendOutputRightStay).contains(&a) => {
                return self.push_output(hold_slot, false, is_up, foreground, route_live);
            }
            a if (ActionId::MigrateWorkspaceLeft..=ActionId::MigrateWorkspaceRight)
                .contains(&a) =>
            {
                return self.push_migrate(hold_slot, is_up, foreground, route_live);
            }
            ActionId::WorkspacePrevious => {
                return self.push_history(
                    hold_slot,
                    WorkspaceHistoryOp::Previous,
                    is_up,
                    foreground,
                    route_live,
                );
            }
            ActionId::WorkspaceSelectPrev => {
                return self.push_history(
                    hold_slot,
                    WorkspaceHistoryOp::Prev,
                    is_up,
                    foreground,
                    route_live,
                );
            }
            ActionId::WorkspaceSelectNext => {
                return self.push_history(
                    hold_slot,
                    WorkspaceHistoryOp::Next,
                    is_up,
                    foreground,
                    route_live,
                );
            }
            ActionId::ToggleMaximize => {
                return self.push_maximize(is_up, foreground, route_live);
            }
            ActionId::ToggleOrientation => {
                return self.push_orientation(is_up, foreground, route_live);
            }
            ActionId::ToggleWorkspaceTiling => {
                return self.push_workspace_tiling(is_up, foreground, route_live);
            }
            ActionId::ToggleFullscreen => {
                return self.push_fullscreen(is_up, foreground, route_live);
            }
            ActionId::ToggleFloat => {
                return self.push_g_arm(GArm::Float, is_up, foreground, route_live);
            }
            ActionId::ToggleSticky => {
                return self.push_g_arm(GArm::Sticky, is_up, foreground, route_live);
            }
            ActionId::LaunchBrowser => {
                return self.push_launch(LaunchKind::Browser, is_up, foreground, route_live);
            }
            ActionId::LaunchTerminal => {
                return self.push_launch(LaunchKind::Terminal, is_up, foreground, route_live);
            }
            // Every catalog action routes above; this only satisfies
            // exhaustiveness for the guard patterns.
            _ => {}
        }
        let idx = catalog_index(hold_slot)?;
        let direction = index_direction(idx);
        if is_up {
            if !self.key_down[idx] {
                return None;
            }
            self.key_down[idx] = false;
            let origin = self.key_origin[idx];
            self.key_origin[idx] = false;
            let op = self.key_op[idx].unwrap_or(SnapOp::Focus);
            self.key_op[idx] = None;
            self.counts[idx].up += 1;
            if origin {
                self.counts[idx].consumed += 1;
                Some(Classified::Snap(SnapIntent {
                    op,
                    direction,
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: true,
                    announce: false,
                }))
            } else {
                self.counts[idx].passed += 1;
                Some(Classified::Snap(SnapIntent {
                    op,
                    direction,
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: false,
                    announce: false,
                }))
            }
        } else {
            // Armed-hold repeats classify BEFORE the fresh-chord guard: a
            // consumed hold stays swallowed until its matching up even when
            // Ctrl/Alt arrive mid-hold, Win is released early, or Shift
            // flips. Only the dispatch (`announce`) needs the live
            // combination to still match the pinned op.
            if self.key_down[idx] {
                self.counts[idx].repeat += 1;
                let op = self.key_op[idx].unwrap_or(SnapOp::Focus);
                if self.key_origin[idx] {
                    let live = self.enabled && self.gate_active && route_live;
                    self.counts[idx].consumed += 1;
                    // Only a Win-held repeat rearms the Start-menu mask: a
                    // bare repeat after Win-up stays swallowed but must not
                    // create a new mask obligation, or a later naked Win tap
                    // would mask Start incorrectly.
                    if self.win_l || self.win_r {
                        self.mask_pending = true;
                        self.mask_trigger = Some(MaskTrigger::Snap { op, direction });
                    }
                    Some(Classified::Snap(SnapIntent {
                        op,
                        direction,
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: true,
                        announce: live,
                    }))
                } else {
                    self.counts[idx].passed += 1;
                    Some(Classified::Snap(SnapIntent {
                        op,
                        direction,
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            } else {
                let op = if (ActionId::MoveLeft..=ActionId::MoveRight).contains(&action) {
                    SnapOp::Move
                } else {
                    SnapOp::Focus
                };
                self.key_down[idx] = true;
                let origin = self.enabled && self.gate_active && route_live;
                self.key_origin[idx] = origin;
                self.key_op[idx] = Some(op);
                self.counts[idx].down += 1;
                if origin {
                    self.counts[idx].consumed += 1;
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::Snap { op, direction });
                    Some(Classified::Snap(SnapIntent {
                        op,
                        direction,
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: true,
                        announce: true,
                    }))
                } else {
                    self.counts[idx].passed += 1;
                    Some(Classified::Snap(SnapIntent {
                        op,
                        direction,
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            }
        }
    }

    /// Resize half of the unified classifier (Win+Alt+key outwards,
    /// Win+Shift+Alt+key inwards, over the directional catalog letters plus
    /// arrow aliases). Same Win/armed-hold/gate/mask contract as the
    /// directional catalog, but Alt selects the arm: fresh downs require
    /// Win+Alt with no Ctrl, Shift selecting the mode. The mode is fixed at
    /// down time from the explicit action (rebinds keep their action even
    /// when the physical key differs) and rides the paired key-up; repeats of
    /// a consumed hold stay swallowed until the matching up but only announce
    /// while the live Win+Alt(+Shift) combination still matches the pinned
    /// mode, so a bare-key repeat after Win-up never re-dispatches. Extra
    /// Ctrl or a missing Win/Alt passes through untracked with no pin.
    /// `route_live` gates fresh consumption and repeat dispatch: a pinned
    /// hold whose chord no longer routes live (disabled or rebound away
    /// mid-hold) stays swallowed without dispatching until its matching up.
    fn push_resize(
        &mut self,
        hold_slot: u32,
        mode: ResizeMode,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        let idx = catalog_index(hold_slot)?;
        let direction = index_direction(idx);
        if is_up {
            if !self.resize_down[idx] {
                return None;
            }
            self.resize_down[idx] = false;
            let origin = self.resize_origin[idx];
            self.resize_origin[idx] = false;
            let pinned = self.resize_mode[idx].unwrap_or(mode);
            self.resize_mode[idx] = None;
            self.resize_counts[idx].up += 1;
            if origin {
                self.resize_counts[idx].consumed += 1;
                Some(Classified::Resize(ResizeIntent {
                    mode: pinned,
                    direction,
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: true,
                    announce: false,
                }))
            } else {
                self.resize_counts[idx].passed += 1;
                Some(Classified::Resize(ResizeIntent {
                    mode: pinned,
                    direction,
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: false,
                    announce: false,
                }))
            }
        } else {
            // Armed-hold repeats classify BEFORE the fresh-chord guard: a
            // consumed hold stays swallowed until its matching up even when
            // Alt/Shift/Ctrl/Win flip mid-hold. Only the dispatch
            // (`announce`) needs the live combination to still match the
            // pinned mode/action.
            if self.resize_down[idx] {
                self.resize_counts[idx].repeat += 1;
                let pinned = self.resize_mode[idx].unwrap_or(mode);
                if self.resize_origin[idx] {
                    let live = self.enabled && self.gate_active && route_live;
                    self.resize_counts[idx].consumed += 1;
                    // Only a Win-held repeat rearms the Start-menu mask: a
                    // bare repeat after Win-up stays swallowed but must not
                    // create a new mask obligation.
                    if self.win_l || self.win_r {
                        self.mask_pending = true;
                        self.mask_trigger = Some(MaskTrigger::Resize {
                            mode: pinned,
                            direction,
                        });
                    }
                    Some(Classified::Resize(ResizeIntent {
                        mode: pinned,
                        direction,
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: true,
                        announce: live,
                    }))
                } else {
                    self.resize_counts[idx].passed += 1;
                    Some(Classified::Resize(ResizeIntent {
                        mode: pinned,
                        direction,
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            } else {
                self.resize_down[idx] = true;
                let origin = self.enabled && self.gate_active && route_live;
                self.resize_origin[idx] = origin;
                self.resize_mode[idx] = Some(mode);
                self.resize_counts[idx].down += 1;
                if origin {
                    self.resize_counts[idx].consumed += 1;
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::Resize { mode, direction });
                    Some(Classified::Resize(ResizeIntent {
                        mode,
                        direction,
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: true,
                        announce: true,
                    }))
                } else {
                    self.resize_counts[idx].passed += 1;
                    Some(Classified::Resize(ResizeIntent {
                        mode,
                        direction,
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            }
        }
    }

    /// History half of the unified classifier (item 1: Win+Ctrl+Tab toggle,
    /// Win+Ctrl+H/K/Left/Up previous, Win+Ctrl+J/L/Down/Right next). Same
    /// Win/armed-hold/gate/mask contract as digits, but Ctrl selects the arm:
    /// fresh downs require Win+Ctrl with no Shift/Alt. The op is fixed at
    /// down time from the explicit action (rebinds keep their action even
    /// when the physical key differs); relative-step repeats ride the armed
    /// hold and dispatch while the live Win+Ctrl combination still matches,
    /// so held-key autorepeat steps repeatedly, while Previous-toggle repeats
    /// stay swallowed (maximize parity, no pingpong). Ups close the pair. Fresh downs
    /// consume iff takeover is on with the shortcut gate active; the owner
    /// rechecks fresh scope/suspension before any select.
    /// `route_live` gates fresh consumption and repeat dispatch: a pinned
    /// hold whose chord no longer routes live stays swallowed without
    /// dispatching until its matching up.
    fn push_history(
        &mut self,
        hold_slot: u32,
        op: WorkspaceHistoryOp,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        let idx = history_index(hold_slot)?;
        if is_up {
            if !self.hist_down[idx] {
                return None;
            }
            self.hist_down[idx] = false;
            let origin = self.hist_origin[idx];
            self.hist_origin[idx] = false;
            self.hist_op[idx] = None;
            self.hist_counts[idx].up += 1;
            if origin {
                self.hist_counts[idx].consumed += 1;
                Some(Classified::WorkspaceHistory(WorkspaceHistoryIntent {
                    op,
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: true,
                    announce: false,
                }))
            } else {
                self.hist_counts[idx].passed += 1;
                Some(Classified::WorkspaceHistory(WorkspaceHistoryIntent {
                    op,
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: false,
                    announce: false,
                }))
            }
        } else {
            // Armed-hold repeats classify before the fresh-chord guard: a
            // consumed hold stays swallowed across mid-hold modifier/Win
            // transitions (only `announce` follows the live combination), a
            // passed hold stays passed.
            if self.hist_down[idx] {
                self.hist_counts[idx].repeat += 1;
                let pinned = self.hist_op[idx].unwrap_or(op);
                if self.hist_origin[idx] {
                    let live = self.enabled && self.gate_active && route_live;
                    self.hist_counts[idx].consumed += 1;
                    if self.win_l || self.win_r {
                        self.mask_pending = true;
                        self.mask_trigger = Some(MaskTrigger::WorkspaceHistory { op: pinned });
                    }
                    // The Previous toggle never re-dispatches on hold
                    // (maximize parity): a held Tab would otherwise pingpong
                    // between the two views. Relative steps keep digit-like
                    // repeat dispatch while live.
                    let announce = live && pinned != WorkspaceHistoryOp::Previous;
                    Some(Classified::WorkspaceHistory(WorkspaceHistoryIntent {
                        op: pinned,
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: true,
                        announce,
                    }))
                } else {
                    self.hist_counts[idx].passed += 1;
                    Some(Classified::WorkspaceHistory(WorkspaceHistoryIntent {
                        op: pinned,
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            } else {
                self.hist_down[idx] = true;
                let origin = self.enabled && self.gate_active && route_live;
                self.hist_origin[idx] = origin;
                self.hist_op[idx] = Some(op);
                self.hist_counts[idx].down += 1;
                if origin {
                    self.hist_counts[idx].consumed += 1;
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::WorkspaceHistory { op });
                    Some(Classified::WorkspaceHistory(WorkspaceHistoryIntent {
                        op,
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: true,
                        announce: true,
                    }))
                } else {
                    self.hist_counts[idx].passed += 1;
                    Some(Classified::WorkspaceHistory(WorkspaceHistoryIntent {
                        op,
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            }
        }
    }

    /// Digit half of the unified classifier: same Win/Ctrl/Alt/armed-hold/
    /// gate/mask contract as the directional catalog. Shift flips select into
    /// send and is fixed at down time; the op rides the paired key-up.
    /// Consumed-hold repeats stay swallowed until the matching up but only
    /// announce while the live combination still matches the pinned op. Fresh
    /// downs consume iff takeover is on with the shortcut gate active; the
    /// owner rechecks fresh identity/scope/elevation/fullscreen/gesture
    /// before any action (send without a live managed origin settles as
    /// unmanaged, never acts on protected windows).
    /// `route_live` gates fresh consumption and repeat dispatch: a pinned
    /// hold whose chord no longer routes live stays swallowed without
    /// dispatching until its matching up.
    fn push_digit(
        &mut self,
        hold_slot: u32,
        op: WorkspaceOp,
        follow: bool,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        if !(VK_0..=VK_9).contains(&hold_slot) {
            return None;
        }
        let slot = (hold_slot - VK_0) as usize;
        if is_up {
            if !self.digit_down[slot] {
                return None;
            }
            self.digit_down[slot] = false;
            let origin = self.digit_origin[slot];
            self.digit_origin[slot] = false;
            let op = self.digit_op[slot].unwrap_or(WorkspaceOp::Select);
            self.digit_op[slot] = None;
            let follow = self.digit_follow[slot];
            self.digit_follow[slot] = true;
            self.digit_counts[slot].up += 1;
            if origin {
                self.digit_counts[slot].consumed += 1;
                Some(Classified::Workspace(WorkspaceIntent {
                    op,
                    index: slot as u8,
                    follow,
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: true,
                    announce: false,
                }))
            } else {
                self.digit_counts[slot].passed += 1;
                Some(Classified::Workspace(WorkspaceIntent {
                    op,
                    index: slot as u8,
                    follow,
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: false,
                    announce: false,
                }))
            }
        } else {
            // Armed-hold repeats classify before the fresh-chord guard, same
            // contract as the directional catalog: consumed holds stay
            // swallowed across mid-hold modifier/Win/Shift transitions (only
            // `announce` follows the live combination), passed holds stay
            // passed.
            if self.digit_down[slot] {
                self.digit_counts[slot].repeat += 1;
                let op = self.digit_op[slot].unwrap_or(WorkspaceOp::Select);
                let follow = self.digit_follow[slot];
                if self.digit_origin[slot] {
                    // Repeats dispatch only while the live chord still
                    // resolves to this route; a mid-hold modifier flip
                    // resolves elsewhere (or nowhere), so it swallows
                    // without dispatching and never flips arms.
                    let live = self.enabled && self.gate_active && route_live;
                    self.digit_counts[slot].consumed += 1;
                    // Win-held repeats only rearm the mask; bare repeats
                    // after Win-up stay swallowed without a new obligation.
                    if self.win_l || self.win_r {
                        self.mask_pending = true;
                        self.mask_trigger = Some(MaskTrigger::Workspace {
                            op,
                            index: slot as u8,
                        });
                    }
                    Some(Classified::Workspace(WorkspaceIntent {
                        op,
                        index: slot as u8,
                        follow,
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: true,
                        announce: live,
                    }))
                } else {
                    self.digit_counts[slot].passed += 1;
                    Some(Classified::Workspace(WorkspaceIntent {
                        op,
                        index: slot as u8,
                        follow,
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            } else {
                self.digit_down[slot] = true;
                let origin = self.enabled && self.gate_active && route_live;
                self.digit_origin[slot] = origin;
                self.digit_op[slot] = Some(op);
                self.digit_follow[slot] = follow;
                self.digit_counts[slot].down += 1;
                if origin {
                    self.digit_counts[slot].consumed += 1;
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::Workspace {
                        op,
                        index: slot as u8,
                    });
                    Some(Classified::Workspace(WorkspaceIntent {
                        op,
                        index: slot as u8,
                        follow,
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: true,
                        announce: true,
                    }))
                } else {
                    self.digit_counts[slot].passed += 1;
                    Some(Classified::Workspace(WorkspaceIntent {
                        op,
                        index: slot as u8,
                        follow,
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            }
        }
    }
}
