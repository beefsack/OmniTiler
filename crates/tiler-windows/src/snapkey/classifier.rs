#![forbid(unsafe_code)]
use super::chords::{
    BindingRoute, PIN_KEYS, PinnedRoute, collide_refusal, collide_trigger, index_direction,
    is_modifier_vk, migrate_direction,
};
use super::*;

use tiler_core::shortcuts::{ActionId, ModifierMask};

impl SnapClassify {
    #[must_use]
    pub fn new(config: KeyboardConfig) -> Self {
        Self {
            win_l: false,
            win_r: false,
            shift: false,
            ctrl: false,
            alt: false,
            key_down: [false; 8],
            key_origin: [false; 8],
            key_op: [None; 8],
            digit_down: [false; 10],
            digit_origin: [false; 10],
            digit_op: [None; 10],
            digit_follow: [true; 10],
            send_down: [false; 8],
            send_origin: [false; 8],
            send_follow: [true; 8],
            send_delta: [0; 8],
            output_down: [false; 8],
            output_origin: [false; 8],
            output_follow: [true; 8],
            migrate_down: [false; 4],
            migrate_origin: [false; 4],
            maximize_down: false,
            maximize_origin: false,
            fullscreen_down: false,
            fullscreen_origin: false,
            float_down: false,
            float_origin: false,
            sticky_down: false,
            sticky_origin: false,
            orientation_down: false,
            orientation_origin: false,
            workspace_tiling_down: false,
            workspace_tiling_origin: false,
            launch_browser_down: false,
            launch_browser_origin: false,
            launch_terminal_down: false,
            launch_terminal_origin: false,
            resize_down: [false; 8],
            resize_origin: [false; 8],
            resize_mode: [None; 8],
            enabled: config.takeover,
            gate_active: true,
            allow_win_l: config.allow_win_l,
            bindings: Default::default(),
            bound_vk: [false; 256],
            phys_pin: [None; 256],
            collide: [None; 256],
            counts: [SnapCounts::default(); 8],
            resize_counts: [SnapCounts::default(); 8],
            digit_counts: [SnapCounts::default(); 10],
            output_counts: [SnapCounts::default(); 8],
            max_counts: SnapCounts::default(),
            fullscreen_counts: SnapCounts::default(),
            float_counts: SnapCounts::default(),
            sticky_counts: SnapCounts::default(),
            orientation_counts: SnapCounts::default(),
            workspace_tiling_counts: SnapCounts::default(),
            launch_browser_counts: SnapCounts::default(),
            launch_terminal_counts: SnapCounts::default(),
            hist_down: [false; 9],
            hist_origin: [false; 9],
            hist_op: [None; 9],
            hist_counts: [SnapCounts::default(); 9],
            migrate_counts: [SnapCounts::default(); 4],
            mask_pending: false,
            mask_trigger: None,
            hold_masked: false,
            mask_recorded: false,
            mask_attempted: 0,
            mask_ok: 0,
            mask_failed: 0,
            mask_skipped: 0,
        }
    }

    /// Discard every carried key edge across a power/session/desktop
    /// discontinuity (see `crate::tray::LandmarkKind`): modifier levels,
    /// hold slots and origins, physical pins and collisions, and the
    /// pending Start-menu mask obligation all reset so a key-up arriving
    /// after the discontinuity passes through harmlessly and no stale
    /// chord can dispatch. Configuration (`enabled`, `gate_active`,
    /// `allow_win_l`, bindings) and every diagnostic counter survive:
    /// bindings are republished by the retained snapshot after a
    /// rebind, and the aggregate counts (including the keyless callback
    /// histogram, owned by the ffi trampoline and never reset here)
    /// remain the headroom evidence across the landmark. No mask pair
    /// is owed after a discard — the secure desktop already consumed
    /// the gesture's Win-up context.
    pub fn discard_carried(&mut self) {
        self.win_l = false;
        self.win_r = false;
        self.shift = false;
        self.ctrl = false;
        self.alt = false;
        self.key_down.fill(false);
        self.key_origin.fill(false);
        self.key_op.fill(None);
        self.digit_down.fill(false);
        self.digit_origin.fill(false);
        self.digit_op.fill(None);
        self.digit_follow.fill(true);
        self.send_down.fill(false);
        self.send_origin.fill(false);
        self.send_follow.fill(true);
        self.send_delta.fill(0);
        self.output_down.fill(false);
        self.output_origin.fill(false);
        self.output_follow.fill(true);
        self.migrate_down.fill(false);
        self.migrate_origin.fill(false);
        self.maximize_down = false;
        self.maximize_origin = false;
        self.fullscreen_down = false;
        self.fullscreen_origin = false;
        self.float_down = false;
        self.float_origin = false;
        self.sticky_down = false;
        self.sticky_origin = false;
        self.orientation_down = false;
        self.orientation_origin = false;
        self.workspace_tiling_down = false;
        self.workspace_tiling_origin = false;
        self.launch_browser_down = false;
        self.launch_browser_origin = false;
        self.launch_terminal_down = false;
        self.launch_terminal_origin = false;
        self.resize_down.fill(false);
        self.resize_origin.fill(false);
        self.resize_mode.fill(None);
        self.phys_pin.fill(None);
        self.collide.fill(None);
        self.hist_down.fill(false);
        self.hist_origin.fill(false);
        self.hist_op.fill(None);
        self.mask_pending = false;
        self.mask_trigger = None;
        self.hold_masked = false;
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn set_gate_active(&mut self, gate_active: bool) {
        self.gate_active = gate_active;
    }

    /// Publish the owner-side flat bindings. Takes effect on the next event;
    /// in-flight held keys keep their down-time slots: consumed holds ride
    /// their stored verdict to the paired key-up, and the Start-menu mask
    /// obligation survives, so no orphan key-up reaches the OS and no naked
    /// Win tap opens Start. Down-time physical routing survives a removed
    /// mapping through the paired release; held repeats keep their consumed
    /// verdict and dispatch only while the live chord still resolves to the
    /// pinned route.
    pub fn set_bindings(
        &mut self,
        bindings: impl Into<std::sync::Arc<super::chords::ChordBindings>>,
    ) {
        let bindings = bindings.into();
        self.bound_vk = [false; PIN_KEYS];
        for &(_, key) in bindings.keys() {
            if let Some(bound) = self.bound_vk.get_mut(key as usize) {
                *bound = true;
            }
        }
        self.bindings = bindings;
    }

    /// True for any physical key the classifier owns: catalog chord keys plus
    /// bound physical keys. The callback's preheld-modifier guard and async
    /// Shift sync treat bound sources exactly like catalog keys.
    #[must_use]
    pub fn is_owned_physical(&self, vk: u32) -> bool {
        is_chord_vk(vk) || (vk as usize) < 256 && self.bound_vk[vk as usize]
    }

    /// Live route for one physical chord at its tracked modifier state: the
    /// compiled route the flat bindings assign, or `None` when the chord is
    /// unbound (pass-through). Win is part of the mask, so a chord pressed
    /// without Win never resolves.
    fn live_route(
        &self,
        physical: u32,
        shift: bool,
        ctrl: bool,
        alt: bool,
    ) -> Option<BindingRoute> {
        let mask = ModifierMask {
            primary: self.win_l || self.win_r,
            ctrl,
            alt,
            shift,
        };
        self.bindings.get(&(mask, physical)).copied()
    }

    /// True when the physical chord still resolves to the pinned route under
    /// the live bindings. Pinned-hold repeats dispatch only while this
    /// holds; otherwise they stay swallowed without dispatching. A mid-hold
    /// modifier flip resolves to a different route (or none), so it stops
    /// dispatch exactly as the former per-arm live checks did.
    fn route_matches(&self, physical: u32, pinned: PinnedRoute) -> bool {
        self.live_route(physical, self.shift, self.ctrl, self.alt)
            .is_some_and(|route| {
                route.action == pinned.action && route.hold_slot == pinned.hold_slot
            })
    }

    fn pin_get(&self, physical: u32) -> Option<PinnedRoute> {
        if (physical as usize) < PIN_KEYS {
            self.phys_pin[physical as usize]
        } else {
            None
        }
    }

    fn pin_set(&mut self, physical: u32, route: PinnedRoute) {
        if (physical as usize) < PIN_KEYS {
            self.phys_pin[physical as usize] = Some(route);
        }
    }

    fn pin_take(&mut self, physical: u32) -> Option<PinnedRoute> {
        if (physical as usize) < PIN_KEYS {
            self.phys_pin[physical as usize].take()
        } else {
            None
        }
    }

    /// Tracked modifier state for the callback's preheld check
    /// `(ctrl, alt, shift)`. A physically held Ctrl/Alt the classifier never
    /// saw (held before install, or injected past the callback guard) forces
    /// pass-through to preserve unowned chords. Supported Shift binds from
    /// the official async sample instead (see `sync_shift_from_async`), so a
    /// preheld Shift correctly selects move/sticky/send rather than leaking.
    pub fn tracked_modifiers(&self) -> (bool, bool, bool) {
        (self.ctrl, self.alt, self.shift)
    }

    /// Bind supported Shift from the official async sample for a fresh chord
    /// down. Preheld Shift (held before install) still selects move/sticky/
    /// send; a missed Shift-up still resolves to focus. Holds already down
    /// keep their down-time op via stored origin, so syncing here never flips
    /// an armed hold.
    #[cfg(any(windows, test))]
    pub(crate) fn sync_shift_from_async(&mut self, async_shift: bool) {
        self.shift = async_shift;
    }

    /// Whether either Win key is currently held (tracked state).
    pub fn win_held(&self) -> bool {
        self.win_l || self.win_r
    }

    /// Whether a physical key currently holds a down without its up: its own
    /// live safe-refusal hold, else its own down-time pin resolved against
    /// the canonical slot it opened. Never reports another physical's
    /// canonical occupant: an unpressed rebound source reads false even
    /// while its canonical target is held elsewhere.
    pub fn key_is_down(&self, vk: u32) -> bool {
        if (vk as usize) < PIN_KEYS && self.collide[vk as usize].is_some() {
            return true;
        }
        match self.pin_get(vk) {
            Some(pinned) => self.canon_is_down(pinned.action, pinned.hold_slot),
            None => false,
        }
    }

    /// Live shape of the hold owning a canonical route, for a colliding
    /// physical's safe refusal: same variant and action identity as the
    /// owner's down (the op stays pinned at the owner's down time, so a
    /// later modifier flip cannot rewrite it). `None` when no hold owns it.
    /// History arms own separate slots from directional/digit arms sharing
    /// one VK, so cross-arm holds never collide.
    fn held_shape(&self, action: ActionId, hold_slot: u32) -> Option<Classified> {
        match action {
            a if (ActionId::FocusLeft..=ActionId::FocusRight).contains(&a)
                || (ActionId::MoveLeft..=ActionId::MoveRight).contains(&a) =>
            {
                let idx = catalog_index(hold_slot)?;
                if !self.key_down[idx] {
                    return None;
                }
                Some(Classified::Snap(SnapIntent {
                    op: self.key_op[idx].unwrap_or(SnapOp::Focus),
                    direction: index_direction(idx),
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.key_origin[idx],
                    announce: false,
                }))
            }
            a if (ActionId::ResizeGrowLeft..=ActionId::ResizeGrowRight).contains(&a)
                || (ActionId::ResizeShrinkLeft..=ActionId::ResizeShrinkRight).contains(&a) =>
            {
                let idx = catalog_index(hold_slot)?;
                if !self.resize_down[idx] {
                    return None;
                }
                Some(Classified::Resize(ResizeIntent {
                    mode: self.resize_mode[idx].unwrap_or(ResizeMode::Outwards),
                    direction: index_direction(idx),
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.resize_origin[idx],
                    announce: false,
                }))
            }
            a if (ActionId::WorkspaceSelect1..=ActionId::WorkspaceSelectTrailing).contains(&a)
                || (ActionId::WorkspaceSend1..=ActionId::WorkspaceSendTrailing).contains(&a)
                || (ActionId::WorkspaceStay1..=ActionId::WorkspaceStayTrailing).contains(&a) =>
            {
                if !is_digit_vk(hold_slot) {
                    return None;
                }
                let slot = (hold_slot - VK_0) as usize;
                if !self.digit_down[slot] {
                    return None;
                }
                Some(Classified::Workspace(WorkspaceIntent {
                    op: self.digit_op[slot].unwrap_or(WorkspaceOp::Select),
                    index: slot as u8,
                    follow: self.digit_follow[slot],
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.digit_origin[slot],
                    announce: false,
                }))
            }
            ActionId::WorkspaceSendPrev
            | ActionId::WorkspaceSendNext
            | ActionId::WorkspaceStayPrev
            | ActionId::WorkspaceStayNext => {
                let idx = relative_send_index(hold_slot)?;
                if !self.send_down[idx] {
                    return None;
                }
                Some(Classified::WorkspaceSend(WorkspaceSendIntent {
                    delta: self.send_delta[idx],
                    follow: self.send_follow[idx],
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.send_origin[idx],
                    announce: false,
                }))
            }
            a if (ActionId::SendOutputLeft..=ActionId::SendOutputRight).contains(&a)
                || (ActionId::SendOutputLeftStay..=ActionId::SendOutputRightStay).contains(&a) =>
            {
                let idx = catalog_index(hold_slot)?;
                if !self.output_down[idx] {
                    return None;
                }
                Some(Classified::WorkspaceOutput(WorkspaceOutputIntent {
                    direction: index_direction(idx),
                    follow: self.output_follow[idx],
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.output_origin[idx],
                    announce: false,
                }))
            }
            a if (ActionId::MigrateWorkspaceLeft..=ActionId::MigrateWorkspaceRight)
                .contains(&a) =>
            {
                let idx = migrate_index(hold_slot)?;
                if !self.migrate_down[idx] {
                    return None;
                }
                Some(Classified::WorkspaceMigrate(WorkspaceMigrateIntent {
                    direction: migrate_direction(idx),
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.migrate_origin[idx],
                    announce: false,
                }))
            }
            ActionId::WorkspacePrevious
            | ActionId::WorkspaceSelectPrev
            | ActionId::WorkspaceSelectNext => {
                let idx = history_index(hold_slot)?;
                if !self.hist_down[idx] {
                    return None;
                }
                Some(Classified::WorkspaceHistory(WorkspaceHistoryIntent {
                    op: self.hist_op[idx].unwrap_or(WorkspaceHistoryOp::Prev),
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.hist_origin[idx],
                    announce: false,
                }))
            }
            ActionId::ToggleMaximize => {
                if !self.maximize_down {
                    return None;
                }
                Some(Classified::Maximize(MaximizeIntent {
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.maximize_origin,
                    announce: false,
                }))
            }
            ActionId::ToggleOrientation => {
                if !self.orientation_down {
                    return None;
                }
                Some(Classified::Orientation(OrientationIntent {
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.orientation_origin,
                    announce: false,
                }))
            }
            ActionId::ToggleWorkspaceTiling => {
                if !self.workspace_tiling_down {
                    return None;
                }
                Some(Classified::WorkspaceTiling(WorkspaceTilingIntent {
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.workspace_tiling_origin,
                    announce: false,
                }))
            }
            ActionId::ToggleFullscreen => {
                if !self.fullscreen_down {
                    return None;
                }
                Some(Classified::Fullscreen(FullscreenIntent {
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.fullscreen_origin,
                    announce: false,
                }))
            }
            ActionId::ToggleFloat => {
                if !self.float_down {
                    return None;
                }
                Some(Classified::Float(FloatIntent {
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.float_origin,
                    announce: false,
                }))
            }
            ActionId::ToggleSticky => {
                if !self.sticky_down {
                    return None;
                }
                Some(Classified::Sticky(StickyIntent {
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.sticky_origin,
                    announce: false,
                }))
            }
            ActionId::LaunchBrowser => {
                if !self.launch_browser_down {
                    return None;
                }
                Some(Classified::Launch(LaunchIntent {
                    kind: LaunchKind::Browser,
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.launch_browser_origin,
                    announce: false,
                }))
            }
            ActionId::LaunchTerminal => {
                if !self.launch_terminal_down {
                    return None;
                }
                Some(Classified::Launch(LaunchIntent {
                    kind: LaunchKind::Terminal,
                    edge: SnapEdge::Down,
                    foreground: true,
                    consumed: self.launch_terminal_origin,
                    announce: false,
                }))
            }
            // Guard arms above cover every catalog action; this only
            // satisfies exhaustiveness for the guard patterns.
            _ => None,
        }
    }

    /// Whether a canonical route currently holds a down without its up.
    /// History arms own separate slots from directional arms sharing one VK;
    /// resize arms share one slot across both modes (one physical key holds
    /// one resize at a time).
    fn canon_is_down(&self, action: ActionId, hold_slot: u32) -> bool {
        match action {
            a if (ActionId::FocusLeft..=ActionId::FocusRight).contains(&a)
                || (ActionId::MoveLeft..=ActionId::MoveRight).contains(&a) =>
            {
                catalog_index(hold_slot).is_some_and(|idx| self.key_down[idx])
            }
            a if (ActionId::ResizeGrowLeft..=ActionId::ResizeGrowRight).contains(&a)
                || (ActionId::ResizeShrinkLeft..=ActionId::ResizeShrinkRight).contains(&a) =>
            {
                catalog_index(hold_slot).is_some_and(|idx| self.resize_down[idx])
            }
            a if (ActionId::WorkspaceSelect1..=ActionId::WorkspaceSelectTrailing).contains(&a)
                || (ActionId::WorkspaceSend1..=ActionId::WorkspaceSendTrailing).contains(&a)
                || (ActionId::WorkspaceStay1..=ActionId::WorkspaceStayTrailing).contains(&a) =>
            {
                is_digit_vk(hold_slot) && self.digit_down[(hold_slot - VK_0) as usize]
            }
            ActionId::WorkspaceSendPrev
            | ActionId::WorkspaceSendNext
            | ActionId::WorkspaceStayPrev
            | ActionId::WorkspaceStayNext => {
                relative_send_index(hold_slot).is_some_and(|idx| self.send_down[idx])
            }
            a if (ActionId::SendOutputLeft..=ActionId::SendOutputRight).contains(&a)
                || (ActionId::SendOutputLeftStay..=ActionId::SendOutputRightStay).contains(&a) =>
            {
                catalog_index(hold_slot).is_some_and(|idx| self.output_down[idx])
            }
            a if (ActionId::MigrateWorkspaceLeft..=ActionId::MigrateWorkspaceRight)
                .contains(&a) =>
            {
                migrate_index(hold_slot).is_some_and(|idx| self.migrate_down[idx])
            }
            ActionId::WorkspacePrevious
            | ActionId::WorkspaceSelectPrev
            | ActionId::WorkspaceSelectNext => {
                history_index(hold_slot).is_some_and(|idx| self.hist_down[idx])
            }
            ActionId::ToggleMaximize => self.maximize_down,
            ActionId::ToggleOrientation => self.orientation_down,
            ActionId::ToggleWorkspaceTiling => self.workspace_tiling_down,
            ActionId::ToggleFullscreen => self.fullscreen_down,
            ActionId::ToggleFloat => self.float_down,
            ActionId::ToggleSticky => self.sticky_down,
            ActionId::LaunchBrowser => self.launch_browser_down,
            ActionId::LaunchTerminal => self.launch_terminal_down,
            _ => false,
        }
    }

    fn note_win_down(&mut self, vk: u32) {
        let already = if vk == VK_LWIN {
            self.win_l
        } else {
            self.win_r
        };
        if already && self.hold_masked {
            // Naked Win auto-repeat after our mask re-arms the Start trigger.
            self.hold_masked = false;
            self.mask_pending = true;
            if self.mask_recorded {
                // A fresh Win hold re-arms the recorder mask with no
                // recorded key yet: restore trigger ownership to the
                // recorded form only when the lane re-arms it; here the
                // pending obligation is the remembered naked-Win one,
                // so drop the recorded claim.
                self.mask_recorded = false;
            }
        }
        if vk == VK_LWIN {
            self.win_l = true;
        } else {
            self.win_r = true;
        }
    }

    /// Physical Win-up bookkeeping + mask-fire decision. Returns the arming
    /// chord when the caller must send the E8 pair before passing this Win-up
    /// through. The Win-up itself always passes. `installed` is false on the
    /// state-only path, which updates bookkeeping without arming a send.
    pub(super) fn win_up_needs_mask(&mut self, vk: u32, installed: bool) -> Option<MaskTrigger> {
        if vk == VK_LWIN {
            self.win_l = false;
        } else {
            self.win_r = false;
        }
        let trigger = if installed && self.mask_pending && !self.hold_masked {
            self.mask_trigger
        } else {
            None
        };
        if trigger.is_some() {
            self.mask_pending = false;
            self.hold_masked = true;
        }
        if !(self.win_l || self.win_r) {
            self.mask_pending = false;
            self.hold_masked = false;
            self.mask_trigger = None;
            self.mask_recorded = false;
        }
        trigger
    }

    /// Recorder lane claim on the current Win hold's mask: the chord
    /// for physical `vk` was relayed for the armed lease, so the E8
    /// pair still fires at Win-up (explicitly consumed, `D4.1`) but
    /// the queued mask evidence names the recording instead of a
    /// tiling trigger, distinguishing it for the owner drain. Called
    /// by the callback after classification consumed the chord.
    pub fn claim_recorded_mask(&mut self, vk: u32) {
        self.mask_pending = true;
        self.mask_recorded = true;
        self.mask_trigger = Some(MaskTrigger::Recorded { key: vk });
    }

    pub fn push(
        &mut self,
        vk: u32,
        is_up: bool,
        foreground: bool,
        injected: bool,
    ) -> Option<Classified> {
        if injected {
            return None;
        }
        if is_win_vk(vk) {
            if is_up {
                let _ = self.win_up_needs_mask(vk, false);
            } else {
                self.note_win_down(vk);
            }
            return None;
        }
        if is_modifier_vk(vk) {
            let held = !is_up;
            match vk {
                VK_CONTROL | VK_LCONTROL | VK_RCONTROL => {
                    self.ctrl = held;
                }
                VK_MENU | VK_LMENU | VK_RMENU => {
                    self.alt = held;
                }
                _ => {
                    self.shift = held;
                }
            }
            return None;
        }
        // Down-time physical routing pinned through the matching up (see
        // `phys_pin`): fresh downs route live (rebound wins over
        // suppression); pinned-hold repeats ride the down-time routing with
        // dispatch gated on the chord still routing live, so a mid-hold
        // table change swallows without dispatching instead of leaking. The
        // Win+L fence keys on the physical chord only: a safe rebound into
        // the canonical L slot works without opt-in, while plain physical
        // Win+L stays gated.
        //
        // Physical identity safety: only a hold the family actually owns
        // pins. Unpinned key-ups always pass untracked (no remap/canonical
        // fallback), so an unrelated release can never consume or clear
        // another physical's slot. A fresh physical routing to an
        // already-held canonical is a collision, never the owner's repeat:
        // it is swallowed as a safe consumed refusal from the live owner's
        // hold shape with its own down-time verdict, paired repeat/up
        // included, never touching the canonical slot and never dispatching.
        let physical = vk;
        let pidx = physical as usize;
        if pidx < PIN_KEYS
            && let Some(tmpl) = self.collide[pidx]
        {
            if is_up {
                self.collide[pidx] = None;
                return Some(collide_refusal(
                    tmpl,
                    SnapEdge::Up,
                    foreground,
                    tmpl.consumed(),
                ));
            }
            if tmpl.consumed() && (self.win_l || self.win_r) {
                self.mask_pending = true;
                self.mask_trigger = collide_trigger(&tmpl);
            }
            return Some(collide_refusal(
                tmpl,
                SnapEdge::Repeat,
                foreground,
                tmpl.consumed(),
            ));
        }
        if is_up {
            // The pin proves this physical opened the hold; the family
            // closes its own paired slot below.
            let pinned = self.pin_take(physical)?;
            return self.push_owned(pinned.hold_slot, pinned.action, true, foreground, true);
        }
        if let Some(pinned) = self.pin_get(physical) {
            let live = self.route_matches(physical, pinned);
            return self.push_owned(pinned.hold_slot, pinned.action, false, foreground, live);
        }
        // Fresh down: refuse before pinning, so a refused chord leaves no
        // orphan pin and its paired key-up passes through as well. Win must
        // be held and the flat bindings must assign this exact chord a
        // route; the route carries the action and hold slot, so no arm is
        // derived from live modifiers here. When kept, a compiled plain
        // Win+L route is gated by the runtime fence below unless the
        // explicit opt-in is on; disabled or rebound-away settings
        // compile no such route.
        if !(self.win_l || self.win_r) {
            return None;
        }
        let route = self.live_route(physical, self.shift, self.ctrl, self.alt)?;
        let (action, hold_slot) = (route.action, route.hold_slot);
        // Plain physical Win+L (no Shift, Ctrl, or Alt) is the OS lock
        // chord: without the runtime opt-in it passes through untracked,
        // so its paired key-up also passes. The fence keys on the physical
        // chord: the only route that can sit there is the focus-right
        // default (validation refuses rebinds onto Win+L), so a safe
        // rebound into the canonical L slot on another physical key still
        // works without opt-in, and a modified Win+L chord keeps whatever
        // route the bindings compiled for that exact chord.
        if action == ActionId::FocusRight
            && hold_slot == VK_L
            && physical == VK_L
            && !self.shift
            && !self.ctrl
            && !self.alt
            && !self.allow_win_l
        {
            return None;
        }
        if self.canon_is_down(action, hold_slot) {
            // Owned by a different physical: swallow as a safe consumed
            // refusal with its own down-time verdict. Passed while the gate
            // is off never holds: it passes through like a suppression.
            if !(self.enabled && self.gate_active) {
                return None;
            }
            let shape = self.held_shape(action, hold_slot)?;
            let down = collide_refusal(shape, SnapEdge::Down, foreground, true);
            if pidx < PIN_KEYS {
                self.collide[pidx] = Some(down);
            }
            self.mask_pending = true;
            self.mask_trigger = collide_trigger(&shape);
            return Some(down);
        }
        self.pin_set(physical, PinnedRoute { hold_slot, action });
        self.push_owned(hold_slot, action, false, foreground, true)
    }
}
