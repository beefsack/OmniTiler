#![forbid(unsafe_code)]
use super::chords::{index_direction, migrate_direction};
use super::intents::GArm;
use super::*;

impl SnapClassify {
    /// Item 2 relative-send half of the unified classifier (Win+Ctrl+Shift+
    /// H/K/Left/Up previous, J/L/Down/Right next). Same Win/armed-hold/gate/
    /// mask contract as history, but Shift selects the send arm: fresh downs
    /// require Win+Ctrl+Shift with no Alt. `follow` pins at down time from the
    /// explicit action (direct chords follow; stay rows rebind through the
    /// stay actions); `delta` pins from the canonical key. Repeats ride the
    /// armed hold and dispatch while the live Win+Ctrl+Shift combination still
    /// matches; ups close the pair. Fresh downs consume iff takeover is on
    /// with the shortcut gate active; the owner rechecks fresh scope/
    /// suspension before any send.
    /// `route_live` gates fresh consumption and repeat dispatch: a pinned
    /// hold whose chord no longer routes live stays swallowed without
    /// dispatching until its matching up.
    pub(super) fn push_relative_send(
        &mut self,
        hold_slot: u32,
        delta: i32,
        follow: bool,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        let idx = relative_send_index(hold_slot)?;
        let intent = |edge: SnapEdge, consumed: bool, announce: bool| {
            Classified::WorkspaceSend(WorkspaceSendIntent {
                delta,
                follow,
                edge,
                foreground,
                consumed,
                announce,
            })
        };
        if is_up {
            if !self.send_down[idx] {
                return None;
            }
            self.send_down[idx] = false;
            let origin = self.send_origin[idx];
            self.send_origin[idx] = false;
            self.send_follow[idx] = true;
            self.send_delta[idx] = 0;
            // Per-slot counts reuse the history-adjacent vocabulary: count in
            // the directional slot matching the canonical key when available.
            if origin {
                return Some(intent(SnapEdge::Up, true, false));
            }
            return Some(intent(SnapEdge::Up, false, false));
        }
        if self.send_down[idx] {
            let pinned_follow = self.send_follow[idx];
            let pinned_delta = self.send_delta[idx];
            let pinned = Classified::WorkspaceSend(WorkspaceSendIntent {
                delta: pinned_delta,
                follow: pinned_follow,
                edge: SnapEdge::Repeat,
                foreground,
                consumed: true,
                announce: false,
            });
            let _ = pinned;
            if self.send_origin[idx] {
                let live = self.enabled && self.gate_active && route_live;
                if self.win_l || self.win_r {
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::WorkspaceSend {
                        delta: pinned_delta,
                        follow: pinned_follow,
                    });
                }
                return Some(Classified::WorkspaceSend(WorkspaceSendIntent {
                    delta: pinned_delta,
                    follow: pinned_follow,
                    edge: SnapEdge::Repeat,
                    foreground,
                    consumed: true,
                    announce: live,
                }));
            }
            return Some(Classified::WorkspaceSend(WorkspaceSendIntent {
                delta: pinned_delta,
                follow: pinned_follow,
                edge: SnapEdge::Repeat,
                foreground,
                consumed: false,
                announce: false,
            }));
        }
        self.send_down[idx] = true;
        let origin = self.enabled && self.gate_active && route_live;
        self.send_origin[idx] = origin;
        self.send_follow[idx] = follow;
        self.send_delta[idx] = delta;
        if origin {
            self.mask_pending = true;
            self.mask_trigger = Some(MaskTrigger::WorkspaceSend { delta, follow });
            Some(intent(SnapEdge::Down, true, true))
        } else {
            Some(intent(SnapEdge::Down, false, false))
        }
    }

    /// Item 5 explicit output-send half of the unified classifier
    /// (Win+Ctrl+Alt+H/J/K/L plus arrow aliases). Same Win/armed-hold/gate/
    /// mask contract as relative sends, but Ctrl+Alt selects the arm: fresh
    /// downs require Win+Ctrl+Alt. Direct chords follow unshifted; a shifted
    /// chord refuses (only an explicit stay rebind routes through the rebound
    /// table, pinning Shift with the stay action). `direction` pins from the
    /// canonical key; `follow` pins at down time from the explicit action.
    /// Repeats ride the armed hold and dispatch while the live Win+Ctrl+Alt
    /// combination still matches the pinned Shift; ups close the pair. Fresh
    /// downs consume iff takeover is on with the shortcut gate active; the
    /// owner rechecks fresh scope/suspension before any send.
    /// `route_live` gates fresh consumption and repeat dispatch: a pinned
    /// hold whose chord no longer routes live stays swallowed without
    /// dispatching until its matching up.
    pub(super) fn push_output(
        &mut self,
        hold_slot: u32,
        follow: bool,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        let idx = catalog_index(hold_slot)?;
        let direction = index_direction(idx);
        let intent = |edge: SnapEdge, consumed: bool, announce: bool| {
            Classified::WorkspaceOutput(WorkspaceOutputIntent {
                direction,
                follow,
                edge,
                foreground,
                consumed,
                announce,
            })
        };
        if is_up {
            if !self.output_down[idx] {
                return None;
            }
            self.output_down[idx] = false;
            let origin = self.output_origin[idx];
            self.output_origin[idx] = false;
            self.output_follow[idx] = true;
            self.output_counts[idx].up += 1;
            if origin {
                self.output_counts[idx].consumed += 1;
                return Some(intent(SnapEdge::Up, true, false));
            }
            self.output_counts[idx].passed += 1;
            return Some(intent(SnapEdge::Up, false, false));
        }
        if self.output_down[idx] {
            self.output_counts[idx].repeat += 1;
            let pinned_follow = self.output_follow[idx];
            if self.output_origin[idx] {
                let live = self.enabled && self.gate_active && route_live;
                if self.win_l || self.win_r {
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::WorkspaceOutput {
                        direction,
                        follow: pinned_follow,
                    });
                }
                self.output_counts[idx].consumed += 1;
                return Some(Classified::WorkspaceOutput(WorkspaceOutputIntent {
                    direction,
                    follow: pinned_follow,
                    edge: SnapEdge::Repeat,
                    foreground,
                    consumed: true,
                    announce: live,
                }));
            }
            self.output_counts[idx].passed += 1;
            return Some(Classified::WorkspaceOutput(WorkspaceOutputIntent {
                direction,
                follow: pinned_follow,
                edge: SnapEdge::Repeat,
                foreground,
                consumed: false,
                announce: false,
            }));
        }
        self.output_down[idx] = true;
        let origin = self.enabled && self.gate_active && route_live;
        self.output_origin[idx] = origin;
        self.output_follow[idx] = follow;
        self.output_counts[idx].down += 1;
        if origin {
            self.output_counts[idx].consumed += 1;
            self.mask_pending = true;
            self.mask_trigger = Some(MaskTrigger::WorkspaceOutput { direction, follow });
            Some(intent(SnapEdge::Down, true, true))
        } else {
            self.output_counts[idx].passed += 1;
            Some(intent(SnapEdge::Down, false, false))
        }
    }

    /// Item 14 whole-workspace migration half of the unified classifier
    /// (rebound Win+Ctrl+Alt+Shift + letter, arrow aliases route into the
    /// letter slot through the rebound table). Same Win/armed-hold/gate/mask
    /// contract as output sends, but the full-modifier chord selects the arm:
    /// fresh downs require Win+Ctrl+Alt+Shift. There is no direct chord
    /// (unshifted Win+Ctrl+Alt stays output follow; any other combination
    /// refuses), so only the explicit migrate action routes here. `direction`
    /// pins from the canonical letter key. Only the down dispatches: a held
    /// migration never re-fires, so repeats stay swallowed while keeping the
    /// mask armed. Fresh downs consume iff takeover is on with the shortcut
    /// gate active; the owner rechecks fresh scope/suspension before any
    /// migration. `route_live` gates fresh consumption: a pinned hold whose
    /// chord no longer routes live stays swallowed without dispatching until
    /// its matching up.
    pub(super) fn push_migrate(
        &mut self,
        hold_slot: u32,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        let idx = migrate_index(hold_slot)?;
        let direction = migrate_direction(idx);
        let intent = |edge: SnapEdge, consumed: bool, announce: bool| {
            Classified::WorkspaceMigrate(WorkspaceMigrateIntent {
                direction,
                edge,
                foreground,
                consumed,
                announce,
            })
        };
        if is_up {
            if !self.migrate_down[idx] {
                return None;
            }
            self.migrate_down[idx] = false;
            let origin = self.migrate_origin[idx];
            self.migrate_origin[idx] = false;
            self.migrate_counts[idx].up += 1;
            if origin {
                self.migrate_counts[idx].consumed += 1;
                return Some(intent(SnapEdge::Up, true, false));
            }
            self.migrate_counts[idx].passed += 1;
            return Some(intent(SnapEdge::Up, false, false));
        }
        if self.migrate_down[idx] {
            self.migrate_counts[idx].repeat += 1;
            if self.migrate_origin[idx] {
                // Held repeat: swallowed, never re-dispatched. A Win-held
                // hold continues to disguise Win, so the mask stays armed; a
                // bare repeat after Win-up must not create a new mask
                // obligation.
                if self.win_l || self.win_r {
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::WorkspaceMigrate { direction });
                }
                self.migrate_counts[idx].consumed += 1;
                return Some(intent(SnapEdge::Repeat, true, false));
            }
            self.migrate_counts[idx].passed += 1;
            return Some(intent(SnapEdge::Repeat, false, false));
        }
        self.migrate_down[idx] = true;
        let origin = self.enabled && self.gate_active && route_live;
        self.migrate_origin[idx] = origin;
        self.migrate_counts[idx].down += 1;
        if origin {
            self.migrate_counts[idx].consumed += 1;
            self.mask_pending = true;
            self.mask_trigger = Some(MaskTrigger::WorkspaceMigrate { direction });
            Some(intent(SnapEdge::Down, true, true))
        } else {
            self.migrate_counts[idx].passed += 1;
            Some(intent(SnapEdge::Down, false, false))
        }
    }

    /// Maximize-toggle half of the unified classifier (Win+M, KDE Meta+M
    /// parity): same Win/Ctrl/Alt/armed-hold/gate/mask contract as the
    /// directional catalog. Shift selects the directional move arm instead,
    /// so any held Shift (or Ctrl/Alt, or missing Win) passes a fresh M
    /// through untracked and the paired key-up also passes. A consumed hold
    /// stays swallowed across later Shift/Ctrl/Alt/Win transitions until its
    /// matching up. Only the down dispatches: KDE shortcuts are
    /// discrete per press, so held repeats are swallowed (mask stays armed)
    /// instead of re-toggling. Ups close the pair. Fresh downs consume iff
    /// takeover is on with the shortcut gate active; the owner rechecks fresh
    /// identity/scope/elevation/fullscreen/gesture before any action.
    pub(super) fn push_maximize(
        &mut self,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        if is_up {
            if !self.maximize_down {
                return None;
            }
            self.maximize_down = false;
            let origin = self.maximize_origin;
            self.maximize_origin = false;
            self.max_counts.up += 1;
            if origin {
                self.max_counts.consumed += 1;
                Some(Classified::Maximize(MaximizeIntent {
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: true,
                    announce: false,
                }))
            } else {
                self.max_counts.passed += 1;
                Some(Classified::Maximize(MaximizeIntent {
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: false,
                    announce: false,
                }))
            }
        } else {
            // Armed-hold repeats classify before the fresh-chord guard: a
            // consumed M hold stays swallowed across later Shift/Ctrl/Alt/Win
            // transitions (never re-dispatched), a passed hold stays passed.
            if self.maximize_down {
                self.max_counts.repeat += 1;
                if self.maximize_origin {
                    // Held repeat: swallowed, never re-dispatched. A Win-held
                    // hold continues to disguise Win, so the mask stays
                    // armed; a bare repeat after Win-up must not create a new
                    // mask obligation.
                    self.max_counts.consumed += 1;
                    if self.win_l || self.win_r {
                        self.mask_pending = true;
                        self.mask_trigger = Some(MaskTrigger::Maximize);
                    }
                    Some(Classified::Maximize(MaximizeIntent {
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: true,
                        announce: false,
                    }))
                } else {
                    self.max_counts.passed += 1;
                    Some(Classified::Maximize(MaximizeIntent {
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            } else {
                self.maximize_down = true;
                let origin = self.enabled && self.gate_active && route_live;
                self.maximize_origin = origin;
                self.max_counts.down += 1;
                if origin {
                    self.max_counts.consumed += 1;
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::Maximize);
                    Some(Classified::Maximize(MaximizeIntent {
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: true,
                        announce: true,
                    }))
                } else {
                    self.max_counts.passed += 1;
                    Some(Classified::Maximize(MaximizeIntent {
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            }
        }
    }

    /// Orientation-toggle half of the unified classifier (Win+O, KDE Meta+O
    /// parity, item 4): same Win/Ctrl/Alt/armed-hold/gate/mask contract as
    /// the maximize arm. Any held Shift (or Ctrl/Alt, or missing Win) passes
    /// a fresh O through untracked and the paired key-up also passes. A
    /// consumed hold stays swallowed across later Shift/Ctrl/Alt/Win
    /// transitions until its matching up. Tentative Windows repeat policy:
    /// only the down dispatches; held repeats are swallowed (mask stays
    /// armed) instead of re-toggling. Ups close the pair. Fresh downs
    /// consume iff takeover is on with the shortcut gate active; the owner
    /// rechecks fresh identity/scope/elevation/fullscreen/gesture before any
    /// action.
    pub(super) fn push_orientation(
        &mut self,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        if is_up {
            if !self.orientation_down {
                return None;
            }
            self.orientation_down = false;
            let origin = self.orientation_origin;
            self.orientation_origin = false;
            self.orientation_counts.up += 1;
            if origin {
                self.orientation_counts.consumed += 1;
                Some(Classified::Orientation(OrientationIntent {
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: true,
                    announce: false,
                }))
            } else {
                self.orientation_counts.passed += 1;
                Some(Classified::Orientation(OrientationIntent {
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: false,
                    announce: false,
                }))
            }
        } else {
            // Armed-hold repeats classify before the fresh-chord guard: a
            // consumed O hold stays swallowed across later Shift/Ctrl/Alt/Win
            // transitions (never re-dispatched), a passed hold stays passed.
            if self.orientation_down {
                self.orientation_counts.repeat += 1;
                if self.orientation_origin {
                    // Held repeat: swallowed, never re-dispatched. A Win-held
                    // hold continues to disguise Win, so the mask stays
                    // armed; a bare repeat after Win-up must not create a new
                    // mask obligation.
                    self.orientation_counts.consumed += 1;
                    if self.win_l || self.win_r {
                        self.mask_pending = true;
                        self.mask_trigger = Some(MaskTrigger::Orientation);
                    }
                    Some(Classified::Orientation(OrientationIntent {
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: true,
                        announce: false,
                    }))
                } else {
                    self.orientation_counts.passed += 1;
                    Some(Classified::Orientation(OrientationIntent {
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            } else {
                self.orientation_down = true;
                let origin = self.enabled && self.gate_active && route_live;
                self.orientation_origin = origin;
                self.orientation_counts.down += 1;
                if origin {
                    self.orientation_counts.consumed += 1;
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::Orientation);
                    Some(Classified::Orientation(OrientationIntent {
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: true,
                        announce: true,
                    }))
                } else {
                    self.orientation_counts.passed += 1;
                    Some(Classified::Orientation(OrientationIntent {
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            }
        }
    }

    /// Workspace-tiling toggle half of the unified classifier (Win+Y, KDE
    /// Meta+Y parity, item 21): same Win/Ctrl/Alt/armed-hold/gate/mask
    /// contract as the orientation arm. Any held Shift (or Ctrl/Alt, or
    /// missing Win) passes a fresh Y through untracked and the paired key-up
    /// also passes. A consumed hold stays swallowed across later transitions
    /// until its matching up. Only the down dispatches: held repeats are
    /// swallowed (mask stays armed) instead of re-toggling the workspace
    /// mode. Ups close the pair. Fresh downs consume iff takeover is on with
    /// the shortcut gate active; the owner rechecks the active scope plus
    /// suspension/elevation before toggling, never touching a window.
    pub(super) fn push_workspace_tiling(
        &mut self,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        if is_up {
            if !self.workspace_tiling_down {
                return None;
            }
            self.workspace_tiling_down = false;
            let origin = self.workspace_tiling_origin;
            self.workspace_tiling_origin = false;
            self.workspace_tiling_counts.up += 1;
            if origin {
                self.workspace_tiling_counts.consumed += 1;
                Some(Classified::WorkspaceTiling(WorkspaceTilingIntent {
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: true,
                    announce: false,
                }))
            } else {
                self.workspace_tiling_counts.passed += 1;
                Some(Classified::WorkspaceTiling(WorkspaceTilingIntent {
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: false,
                    announce: false,
                }))
            }
        } else {
            // Armed-hold repeats classify before the fresh-chord guard: a
            // consumed Y hold stays swallowed across later Shift/Ctrl/Alt/Win
            // transitions (never re-dispatched), a passed hold stays passed.
            if self.workspace_tiling_down {
                self.workspace_tiling_counts.repeat += 1;
                if self.workspace_tiling_origin {
                    // Held repeat: swallowed, never re-dispatched. A Win-held
                    // hold continues to disguise Win, so the mask stays
                    // armed; a bare repeat after Win-up must not create a new
                    // mask obligation.
                    self.workspace_tiling_counts.consumed += 1;
                    if self.win_l || self.win_r {
                        self.mask_pending = true;
                        self.mask_trigger = Some(MaskTrigger::WorkspaceTiling);
                    }
                    Some(Classified::WorkspaceTiling(WorkspaceTilingIntent {
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: true,
                        announce: false,
                    }))
                } else {
                    self.workspace_tiling_counts.passed += 1;
                    Some(Classified::WorkspaceTiling(WorkspaceTilingIntent {
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            } else {
                self.workspace_tiling_down = true;
                let origin = self.enabled && self.gate_active && route_live;
                self.workspace_tiling_origin = origin;
                self.workspace_tiling_counts.down += 1;
                if origin {
                    self.workspace_tiling_counts.consumed += 1;
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::WorkspaceTiling);
                    Some(Classified::WorkspaceTiling(WorkspaceTilingIntent {
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: true,
                        announce: true,
                    }))
                } else {
                    self.workspace_tiling_counts.passed += 1;
                    Some(Classified::WorkspaceTiling(WorkspaceTilingIntent {
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            }
        }
    }

    /// Fullscreen-toggle half of the unified classifier (Win+F11 authentic,
    /// Win+Ctrl+F11 Compatible, KDE Meta+F11 parity): same Win/Shift/Alt/
    /// armed-hold/gate/mask contract as the
    /// maximize arm, except Ctrl selects the Compatible arm. Any held Shift
    /// (or Alt, or missing Win) passes a
    /// fresh F11 through untracked and the paired key-up also passes. A
    /// consumed hold stays swallowed across later transitions until its
    /// matching up. Only the down dispatches:
    /// held repeats are swallowed (mask stays armed) instead of re-toggling.
    /// Ups close the pair. Fresh downs consume iff takeover is on with the
    /// shortcut gate active; the owner rechecks fresh identity/scope/
    /// elevation/fullscreen/gesture before any action. Fresh Ctrl+Win+F11
    /// without an explicit rebind never arrives here: `direct_action` refuses
    /// Ctrl, so only the rebound chord routes via the remap table.
    pub(super) fn push_fullscreen(
        &mut self,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        if is_up {
            if !self.fullscreen_down {
                return None;
            }
            self.fullscreen_down = false;
            let origin = self.fullscreen_origin;
            self.fullscreen_origin = false;
            self.fullscreen_counts.up += 1;
            if origin {
                self.fullscreen_counts.consumed += 1;
                Some(Classified::Fullscreen(FullscreenIntent {
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: true,
                    announce: false,
                }))
            } else {
                self.fullscreen_counts.passed += 1;
                Some(Classified::Fullscreen(FullscreenIntent {
                    edge: SnapEdge::Up,
                    foreground,
                    consumed: false,
                    announce: false,
                }))
            }
        } else {
            // Armed-hold repeats classify before the fresh-chord guard, same
            // contract as maximize: consumed holds stay swallowed, passed
            // holds stay passed.
            if self.fullscreen_down {
                self.fullscreen_counts.repeat += 1;
                if self.fullscreen_origin {
                    // Held repeat: swallowed, never re-dispatched. A Win-held
                    // hold continues to disguise Win, so the mask stays
                    // armed; a bare repeat after Win-up must not create a new
                    // mask obligation.
                    self.fullscreen_counts.consumed += 1;
                    if self.win_l || self.win_r {
                        self.mask_pending = true;
                        self.mask_trigger = Some(MaskTrigger::Fullscreen);
                    }
                    Some(Classified::Fullscreen(FullscreenIntent {
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: true,
                        announce: false,
                    }))
                } else {
                    self.fullscreen_counts.passed += 1;
                    Some(Classified::Fullscreen(FullscreenIntent {
                        edge: SnapEdge::Repeat,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            } else {
                self.fullscreen_down = true;
                let origin = self.enabled && self.gate_active && route_live;
                self.fullscreen_origin = origin;
                self.fullscreen_counts.down += 1;
                if origin {
                    self.fullscreen_counts.consumed += 1;
                    self.mask_pending = true;
                    self.mask_trigger = Some(MaskTrigger::Fullscreen);
                    Some(Classified::Fullscreen(FullscreenIntent {
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: true,
                        announce: true,
                    }))
                } else {
                    self.fullscreen_counts.passed += 1;
                    Some(Classified::Fullscreen(FullscreenIntent {
                        edge: SnapEdge::Down,
                        foreground,
                        consumed: false,
                        announce: false,
                    }))
                }
            }
        }
    }

    /// Shared G-key arm (float and sticky halves): same Win/Alt/
    /// armed-hold/gate/mask contract as the maximize arm, except the float
    /// half additionally accepts the Compatible Win+Ctrl arm. A fresh down
    /// routes by Shift; held repeats ride the armed hold regardless of later
    /// Shift/Ctrl. Only the down dispatches: held repeats are swallowed (mask
    /// stays armed) instead of re-toggling. Ups close the pair. Fresh downs
    /// consume iff takeover is on with the shortcut gate active; the owner
    /// rechecks fresh identity/scope/elevation/fullscreen/gesture before any
    /// action. Fresh Ctrl+Win+G without an explicit rebind never arrives
    /// here: `direct_action` refuses Ctrl, so only the rebound chord routes
    /// via the remap table. The sticky half still refuses Ctrl.
    pub(super) fn push_g_arm(
        &mut self,
        arm: GArm,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        let sticky = arm == GArm::Sticky;
        let trigger = if sticky {
            MaskTrigger::Sticky
        } else {
            MaskTrigger::Float
        };
        let (down, origin, counts) = if sticky {
            (
                &mut self.sticky_down,
                &mut self.sticky_origin,
                &mut self.sticky_counts,
            )
        } else {
            (
                &mut self.float_down,
                &mut self.float_origin,
                &mut self.float_counts,
            )
        };
        let intent = |edge: SnapEdge, consumed: bool, announce: bool| {
            if sticky {
                Classified::Sticky(StickyIntent {
                    edge,
                    foreground,
                    consumed,
                    announce,
                })
            } else {
                Classified::Float(FloatIntent {
                    edge,
                    foreground,
                    consumed,
                    announce,
                })
            }
        };
        if is_up {
            if !*down {
                return None;
            }
            *down = false;
            let had_origin = *origin;
            *origin = false;
            counts.up += 1;
            if had_origin {
                counts.consumed += 1;
                Some(intent(SnapEdge::Up, true, false))
            } else {
                counts.passed += 1;
                Some(intent(SnapEdge::Up, false, false))
            }
        } else {
            // Armed-hold repeats classify before the fresh-chord guard: a
            // consumed G hold stays swallowed across later Ctrl/Alt/Win/Shift
            // transitions (never flipping arms), a passed hold stays passed.
            if *down {
                counts.repeat += 1;
                if *origin {
                    // Held repeat: swallowed, never re-dispatched. A Win-held
                    // hold continues to disguise Win, so the mask stays
                    // armed; a bare repeat after Win-up must not create a new
                    // mask obligation. Shift is op-fixed at down time: a
                    // later Shift never flips this repeat into the other arm.
                    counts.consumed += 1;
                    if self.win_l || self.win_r {
                        self.mask_pending = true;
                        self.mask_trigger = Some(trigger);
                    }
                    Some(intent(SnapEdge::Repeat, true, false))
                } else {
                    counts.passed += 1;
                    Some(intent(SnapEdge::Repeat, false, false))
                }
            } else {
                *down = true;
                let has_origin = self.enabled && self.gate_active && route_live;
                *origin = has_origin;
                counts.down += 1;
                if has_origin {
                    counts.consumed += 1;
                    self.mask_pending = true;
                    self.mask_trigger = Some(trigger);
                    Some(intent(SnapEdge::Down, true, true))
                } else {
                    counts.passed += 1;
                    Some(intent(SnapEdge::Down, false, false))
                }
            }
        }
    }

    /// Launcher half of the unified classifier (Win+B browser, Win+T
    /// terminal): same Win/Ctrl/Alt/armed-hold/gate/mask contract as the
    /// maximize arm. Any held Shift (or Ctrl/Alt, or missing Win) passes a
    /// fresh chord through untracked and the paired key-up also passes. A
    /// consumed hold stays swallowed across later Shift/Ctrl/Alt/Win
    /// transitions until its matching up. Only the down dispatches: held
    /// repeats are swallowed (mask stays armed) instead of re-spawning. Ups
    /// close the pair. Fresh downs consume iff takeover is on with the
    /// shortcut gate active; the owner spawns without touching any window.
    pub(super) fn push_launch(
        &mut self,
        kind: LaunchKind,
        is_up: bool,
        foreground: bool,
        route_live: bool,
    ) -> Option<Classified> {
        let trigger = match kind {
            LaunchKind::Browser => MaskTrigger::LaunchBrowser,
            LaunchKind::Terminal => MaskTrigger::LaunchTerminal,
        };
        let (down, origin, counts) = match kind {
            LaunchKind::Browser => (
                &mut self.launch_browser_down,
                &mut self.launch_browser_origin,
                &mut self.launch_browser_counts,
            ),
            LaunchKind::Terminal => (
                &mut self.launch_terminal_down,
                &mut self.launch_terminal_origin,
                &mut self.launch_terminal_counts,
            ),
        };
        let intent = |edge: SnapEdge, consumed: bool, announce: bool| {
            Classified::Launch(LaunchIntent {
                kind,
                edge,
                foreground,
                consumed,
                announce,
            })
        };
        if is_up {
            if !*down {
                return None;
            }
            *down = false;
            let had_origin = *origin;
            *origin = false;
            counts.up += 1;
            if had_origin {
                counts.consumed += 1;
                Some(intent(SnapEdge::Up, true, false))
            } else {
                counts.passed += 1;
                Some(intent(SnapEdge::Up, false, false))
            }
        } else {
            // Armed-hold repeats classify before the fresh-chord guard: a
            // consumed launcher hold stays swallowed across later
            // Shift/Ctrl/Alt/Win transitions (never re-dispatched), a passed
            // hold stays passed.
            if *down {
                counts.repeat += 1;
                if *origin {
                    // Held repeat: swallowed, never re-dispatched. A Win-held
                    // hold continues to disguise Win, so the mask stays
                    // armed; a bare repeat after Win-up must not create a new
                    // mask obligation.
                    counts.consumed += 1;
                    if self.win_l || self.win_r {
                        self.mask_pending = true;
                        self.mask_trigger = Some(trigger);
                    }
                    Some(intent(SnapEdge::Repeat, true, false))
                } else {
                    counts.passed += 1;
                    Some(intent(SnapEdge::Repeat, false, false))
                }
            } else {
                *down = true;
                let has_origin = self.enabled && self.gate_active && route_live;
                *origin = has_origin;
                counts.down += 1;
                if has_origin {
                    counts.consumed += 1;
                    self.mask_pending = true;
                    self.mask_trigger = Some(trigger);
                    Some(intent(SnapEdge::Down, true, true))
                } else {
                    counts.passed += 1;
                    Some(intent(SnapEdge::Down, false, false))
                }
            }
        }
    }
}

/// World command for one consumed Super+Y down (`push_workspace_tiling`
/// announce arm): the neutral active toggle. Neither output nor
/// workspace is named, per the recorded omitted-out+ws decision: core
/// resolves its retained active output at execution time - the
/// cursor-crossing latch, or a confirmed keyboard-focus-move candidate,
/// falling back to the report's fresh cursor output - and flips the
/// workspace that output is showing. Raw foreground alone never
/// selects the active output, so an unmanaged or absent foreground
/// does not retarget the toggle; with no resolvable active output or
/// shown workspace core refuses it. The adapter cache is never
/// consulted here.
pub fn workspace_tiling_command() -> tiler_core::world_report::WorldCommand {
    tiler_core::world_report::WorldCommand::ToggleActiveWorkspaceTiling
}

#[cfg(test)]
mod workspace_tiling_routing_tests {
    use super::workspace_tiling_command;
    use tiler_core::directional::{OutputId, WindowId};
    use tiler_core::geometry::Rect;
    use tiler_core::size_hints::WindowSizeHints;
    use tiler_core::world_engine::{WorldEngine, WorldOutcome};
    use tiler_core::world_report::{
        BatchDisposition, CommandDisposition, CommandRejectKind, PresentationIngressV4,
        PresentationRowV4, ScreenReport, TilingMode, WORLD_CONTRACT_VERSION, WindowFact,
        WorldCommand, WorldReportV4,
    };

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    fn screen(output: &str, x: i32) -> ScreenReport {
        ScreenReport {
            output: OutputId(output.to_owned()),
            full_rect: Some(rect(x, 0, 800, 600)),
            work_area: Some(rect(x, 0, 800, 560)),
            complete: true,
            scale: 1.0,
            identity: tiler_core::world_report::OutputIdentity::unknown(),
        }
    }

    fn fact(window: &str, output: &str, x: i32, managed: bool) -> WindowFact {
        WindowFact {
            window: WindowId(window.to_owned()),
            output: Some(OutputId(output.to_owned())),
            rect: Some(rect(x, 0, 40, 90)),
            fullscreen: Some(false),
            maximized: Some(false),
            sticky: Some(false),
            hints: Some(WindowSizeHints::none()),
            minimized: Some(false),
            native_workspace: tiler_core::world_report::NativeWorkspaceFact::Omitted,
            host_hidden: Some(false),
            privileged: Some(false),
            managed: Some(managed),
            accepts_input: Some(true),
            activation_inhibited: Some(false),
            tool_window: Some(false),
            owned: Some(false),
            transient: Some(false),
            modal: Some(false),
            resizable: Some(true),
            above: Some(false),
            below: Some(false),
            owner: None,
            parent: None,
            role: None,
            app_id: None,
            executable: Some("synthetic.exe".to_owned()),
            process_id: Some("foreign-pid".to_owned()),
            class: Some("Synthetic".to_owned()),
            title: None,
            window_type: Some(tiler_core::world_report::WindowType::Normal),
            activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
            layer: Some(0),
            shell_surface: Some(false),
            fullscreen_owner: None,
            fullscreen_exitable: None,
            suppression_available: None,
            visibility: tiler_core::world_report::VisibilityFact {
                visible: Some(true),
                suppression_owned: None,
            },
            detached_surface: None,
            home_seed: None,
        }
    }

    fn report(
        seq: u64,
        windows: Vec<WindowFact>,
        cursor: Option<(i32, i32)>,
        focused: &str,
        foreground_known: bool,
        command: Option<WorldCommand>,
    ) -> WorldReportV4 {
        WorldReportV4 {
            contract_version: WORLD_CONTRACT_VERSION,
            adapter_incarnation: "adapter-1".to_owned(),
            core_generation: "gen-1".to_owned(),
            observation_seq: seq,
            request_seq: seq,
            request_id: format!("req-{seq}"),
            command_seq: command.as_ref().map(|_| 11),
            command,
            screens: vec![screen("out-a", 0), screen("out-b", 800)],
            held_screens: Vec::new(),
            windows,
            held_windows: Vec::new(),
            closed: Vec::new(),
            native: vec![],
            held_native: Vec::new(),
            cursor,
            cursor_hit: None,
            focused_global: focused.to_owned(),
            foreground_known,
            action_foreground: None,
            action_cached: None,
            action_outputs: Vec::new(),
            primary_output: None,
            inventory_complete: true,
            gesture_barrier: false,
            gesture: None,
            monotonic_ms: 0,
            frames: Vec::new(),
            member_attempts: Vec::new(),
            view_attempts: Vec::new(),
            creation_attempts: Vec::new(),
            held_attempts: Vec::new(),
            state_attempts: Vec::new(),
            visibility_attempts: Vec::new(),
            focus_changes: None,
            focus_feedback: Vec::new(),
            presentation: PresentationRowV4::Valid(PresentationIngressV4 {
                foreground: focused.to_owned(),
                foreground_minimized: Some(false),
                foreground_maximized: Some(false),
                foreground_fullscreen: Some(false),
                foreground_host_hidden: Some(false),
                foreground_hidden_workspace: Some(false),
                foreground_frame: None,
                chord_held: false,
                move_window: String::new(),
                pager_order: Vec::new(),
                pager_frames: Vec::new(),
                witness: None,
                foreground_out: None,
            }),
            intent_records: Vec::new(),
            renderer_input: None,
            pointer_activity: None,
            warp_spent: None,
        }
    }

    fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) {
        match tiler_protocol::world_admission::handle_report_checked(engine, report, &[]).outcome {
            WorldOutcome::Accepted(_) => {}
            other => panic!("expected accepted, got {other:?}"),
        }
    }

    fn accepted_dispositions(
        engine: &mut WorldEngine,
        report: &WorldReportV4,
    ) -> Vec<BatchDisposition> {
        let transition =
            tiler_protocol::world_admission::handle_report_checked(engine, report, &[]);
        match transition.outcome {
            WorldOutcome::Accepted(_) => transition.dispositions,
            other => panic!("expected accepted, got {other:?}"),
        }
    }

    fn assert_tiling_toggle_refused(dispositions: &[BatchDisposition]) {
        assert!(
            dispositions.iter().any(|row| {
                row.disposition
                    == CommandDisposition::Refused(CommandRejectKind::TilingTargetUnknown)
            }),
            "expected Refused(TilingTargetUnknown), got {dispositions:?}"
        );
    }

    /// Two outputs, one managed window each; returns the engine and
    /// each output's shown workspace id.
    fn seeded() -> (WorldEngine, String, String) {
        seeded_with(vec![
            fact("win-a", "out-a", 0, true),
            fact("win-b", "out-b", 800, true),
        ])
    }

    fn seeded_with(windows: Vec<WindowFact>) -> (WorldEngine, String, String) {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let boot = report(1, windows, None, "", false, None);
        let reply =
            match tiler_protocol::world_admission::handle_report_checked(&mut engine, &boot, &[])
                .outcome
            {
                WorldOutcome::Accepted(reply) => reply,
                other => panic!("expected accepted, got {other:?}"),
            };
        let ws = |output: &str| {
            reply
                .workspaces
                .iter()
                .find(|row| row.output.0 == output)
                .map(|row| row.id.clone())
                .unwrap_or_else(|| panic!("workspace for {output}"))
        };
        let (ws_a, ws_b) = (ws("out-a"), ws("out-b"));
        assert_eq!(engine.logical_tiling("out-a", &ws_a), TilingMode::Tiled);
        assert_eq!(engine.logical_tiling("out-b", &ws_b), TilingMode::Tiled);
        (engine, ws_a, ws_b)
    }

    fn windows() -> Vec<WindowFact> {
        vec![
            fact("win-a", "out-a", 0, true),
            fact("win-b", "out-b", 800, true),
        ]
    }

    #[test]
    fn super_y_toggles_cursor_active_second_output_not_first() {
        // No focus at all: the fresh cursor on out-b is core's active
        // fallback for this report, so the neutral command flips
        // out-b's shown workspace and leaves out-a tiled. The old
        // adapter-resolved constructor named the cached first output
        // explicitly and flipped out-a instead.
        let (mut engine, ws_a, ws_b) = seeded();
        let toggle = report(
            2,
            windows(),
            Some((810, 10)),
            "",
            false,
            Some(workspace_tiling_command()),
        );
        accepted(&mut engine, &toggle);
        assert_eq!(
            engine.logical_tiling("out-b", &ws_b),
            TilingMode::Floating,
            "out-b ({ws_b}) must flip; out-a ({ws_a}) = {:?}",
            engine.logical_tiling("out-a", &ws_a)
        );
        assert_eq!(
            engine.logical_tiling("out-a", &ws_a),
            TilingMode::Tiled,
            "first output stays tiled"
        );
    }

    #[test]
    fn settled_active_output_and_view_name_the_toggled_scope() {
        // The adapter reads the applied toggle's exact scope back
        // from the engine after delivery: the settled active output
        // is the cursor output the toggle resolved, and its shown
        // workspace is the one that flipped.
        let (mut engine, _ws_a, ws_b) = seeded();
        let toggle = report(
            2,
            windows(),
            Some((810, 10)),
            "",
            false,
            Some(workspace_tiling_command()),
        );
        accepted(&mut engine, &toggle);
        let active = engine
            .settled_active_output()
            .expect("cursor toggle settles an active output");
        assert_eq!(active.0, "out-b");
        assert_eq!(engine.logical_view("out-b").as_deref(), Some(ws_b.as_str()));
        assert_eq!(engine.logical_tiling("out-b", &ws_b), TilingMode::Floating);
    }

    #[test]
    fn super_y_unmanaged_foreground_alone_does_not_select() {
        // An unmanaged foreground window on out-b, with no cursor and
        // no latched active output: raw foreground never selects the
        // core active output, so the toggle refuses and flips nothing.
        let (mut engine, ws_a, ws_b) = seeded_with(vec![
            fact("win-a", "out-a", 0, true),
            fact("win-b", "out-b", 800, false),
        ]);
        let toggle = report(
            2,
            vec![
                fact("win-a", "out-a", 0, true),
                fact("win-b", "out-b", 800, false),
            ],
            None,
            "win-b",
            true,
            Some(workspace_tiling_command()),
        );
        let dispositions = accepted_dispositions(&mut engine, &toggle);
        assert_tiling_toggle_refused(&dispositions);
        assert_eq!(engine.logical_tiling("out-a", &ws_a), TilingMode::Tiled);
        assert_eq!(engine.logical_tiling("out-b", &ws_b), TilingMode::Tiled);
    }

    #[test]
    fn super_y_no_focus_no_cursor_refuses() {
        let (mut engine, ws_a, ws_b) = seeded();
        let toggle = report(
            2,
            windows(),
            None,
            "",
            false,
            Some(workspace_tiling_command()),
        );
        let dispositions = accepted_dispositions(&mut engine, &toggle);
        assert_tiling_toggle_refused(&dispositions);
        assert_eq!(engine.logical_tiling("out-a", &ws_a), TilingMode::Tiled);
        assert_eq!(engine.logical_tiling("out-b", &ws_b), TilingMode::Tiled);
    }

    #[test]
    fn super_y_empty_secondary_flips_despite_managed_foreground_on_first() {
        // out-b is present but empty (no windows); the cursor sits on
        // out-b while a managed window on out-a holds foreground.
        // Core's active fallback is the fresh cursor output, so the
        // empty secondary's shown workspace flips and out-a stays
        // tiled - the raw managed foreground on out-a does not
        // retarget the toggle, and the old adapter-resolved explicit
        // constructor (cached first output) flipped out-a instead.
        let (mut engine, ws_a, ws_b) = seeded_with(vec![fact("win-a", "out-a", 0, true)]);
        let toggle = report(
            2,
            vec![fact("win-a", "out-a", 0, true)],
            Some((810, 10)),
            "win-a",
            true,
            Some(workspace_tiling_command()),
        );
        accepted(&mut engine, &toggle);
        assert_eq!(
            engine.logical_tiling("out-b", &ws_b),
            TilingMode::Floating,
            "empty secondary shown workspace ({ws_b}) must flip; out-a ({ws_a}) = {:?}",
            engine.logical_tiling("out-a", &ws_a)
        );
        assert_eq!(
            engine.logical_tiling("out-a", &ws_a),
            TilingMode::Tiled,
            "managed foreground on the first output stays tiled"
        );
    }
}
