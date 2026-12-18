#![forbid(unsafe_code)]
//! Actuator mechanics for [`LiveNative`](super::LiveNative): identity and
//! lifetime gates, fullscreen and exact-desktop vetoes, homing and arrival
//! helpers, and the hide/reveal commit lanes behind the `NativeOps` surface.

use super::super::HiddenRecord;
use super::super::visibility_diag::RevealRecord;
use super::super::world_diff::{FreshWindow, IntentStorage};
#[cfg(test)]
use super::slot_storage;
use super::{
    AdmitOutcome, DesktopProof, FocusWriteVetoDetail, HidePost, LiveNative, NativeOps, Revealed,
    exe_basename, intent_storage_of,
};
use crate::model::ProcessIdentity;
use crate::native_guards::WindowKey;
use crate::product_hide::sys::VisibilityPostTrace;
use tiler_core::geometry::Rect;

impl<'a> LiveNative<'a> {
    pub(super) fn key_of(&self, token: &str) -> Option<WindowKey> {
        self.token_key.get(token).cloned()
    }

    /// Device key for one wire output id (`o1..`), if the mechanical map
    /// names it.
    pub(super) fn device_for_output(&self, output: &str) -> Option<String> {
        self.output_tokens
            .iter()
            .find(|(_, token)| token.as_str() == output)
            .map(|(device, _)| device.clone())
    }

    /// Committed hidden flag: the hide-claim ledger only, never a policy
    /// table.
    pub(super) fn committed_hidden(&self, key: &WindowKey) -> bool {
        self.hidden_claims.contains_key(key)
    }

    /// Durable sticky desire for one member: the canonical packed intent
    /// slot's sticky prior. Unknown storage (unreadable/corrupt/foreign
    /// lifetime) reads as not sticky, never as an inferred desire.
    pub(super) fn sticky_of(&self, key: &WindowKey) -> bool {
        self.intent_storage
            .get(key)
            .is_some_and(|storage| storage.sticky_prior.is_some())
    }

    pub(super) fn read_intent_for(&mut self, key: &WindowKey) -> Option<IntentStorage> {
        #[cfg(test)]
        if crate::product_hide::sys::fake::marker_active(key.hwnd) {
            let expected = self.member_identity.get(key).cloned()?;
            if !self.identity_ok(key, &expected) || !self.lifetime_ok(key) {
                return None;
            }
            return slot_storage(crate::product_hide::sys::read_intent_slot(key.hwnd));
        }
        intent_storage_of(key, self.stored_tag(key)?)
    }

    pub(super) fn window_intent(&mut self, key: &WindowKey) -> IntentStorage {
        #[cfg(test)]
        if !crate::ffi::is_window(key.hwnd)
            && !crate::product_hide::sys::fake::marker_active(key.hwnd)
        {
            return self.intent_storage.get(key).copied().unwrap_or_default();
        }
        self.read_intent_for(key).unwrap_or_default()
    }

    /// Prior topmost band owned by this exact window lifetime, read from the
    /// durable `above` preimage (written only when the project raises the
    /// band and cleared only after a proven restore). Absent means the
    /// project never raised it, so no hide bypass.
    fn above_prior_topmost(&self, key: &WindowKey) -> Option<bool> {
        let tag = self.stored_tag(key)?;
        super::super::above_preimage::load(self.dir, key.hwnd, key.pid, &key.creation, tag)
            .map(|row| row.prior_topmost)
    }

    pub(super) fn stored_tag(&self, key: &WindowKey) -> Option<&str> {
        self.member_tags.get(key).map(String::as_str)
    }

    pub(super) fn identity_ok(&mut self, key: &WindowKey, expected: &ProcessIdentity) -> bool {
        if key.pid != expected.pid || key.creation != expected.process_creation {
            return false;
        }
        let Some(live) = (self.prims.process_identity)(key.hwnd) else {
            return false;
        };
        live.pid == expected.pid
            && live.process_creation == expected.process_creation
            && live.exe_path == expected.exe_path
            && live.user_sid == expected.user_sid
            && live.session_id == expected.session_id
            && live.user_sid == self.me.user_sid
            && live.session_id == self.me.session_id
    }

    pub(super) fn lifetime_ok(&mut self, key: &WindowKey) -> bool {
        let stored = self.stored_tag(key).unwrap_or_default().to_owned();
        if stored.is_empty() {
            return false;
        }
        let live = (self.prims.member_tag)(key.hwnd);
        crate::native_guards::visible_lifetime_ok(&stored, live.as_deref())
    }

    /// Iconic-subject fallback for one unobservable, not-committed-hidden
    /// member: a minimized window fails the visible observer (minimize
    /// omission), so its live facts and frame are unreadable. The identity
    /// (member-identity map plus live process read) and the lifetime tag
    /// must still prove; only then does the membership lane get a
    /// frameless, factless row (`iconic: true`). Never geometry or facts
    /// that were not read.
    pub(super) fn read_iconic_window(
        &mut self,
        key: WindowKey,
        token: &str,
    ) -> Option<FreshWindow> {
        if !(self.prims.is_iconic)(key.hwnd) {
            return None;
        }
        let expected = self.member_identity.get(&key).cloned()?;
        if !self.identity_ok(&key, &expected) || !self.lifetime_ok(&key) {
            return None;
        }
        let (output, workspace) = self.committed_homing(token).unwrap_or_default();
        let intent = self.window_intent(&key);
        let live_tag = (self.prims.member_tag)(key.hwnd);
        Some(FreshWindow {
            key,
            token: token.to_owned(),
            frame: None,
            facts: None,
            output,
            workspace,
            iconic: true,
            hidden: false,
            sticky: intent.sticky_prior.is_some(),
            floating: intent.is_floating(),
            live_tag,
        })
    }

    /// Shared admission fences for one hide (scope,
    /// hosted child, visible lifetime).
    fn admit_gates(
        &mut self,
        key: &WindowKey,
        expected: &ProcessIdentity,
    ) -> Result<(), AdmitOutcome> {
        if !crate::tiling::scope_allows(self.scope, &expected.exe_path) {
            return Err(AdmitOutcome::Refused);
        }
        if !super::super::inspection::hosted_gate_allows(
            &expected.exe_path,
            key.hwnd,
            expected.pid,
            self.scope_hosts,
        ) {
            return Err(AdmitOutcome::Refused);
        }
        let stored = self.stored_tag(key).unwrap_or_default().to_owned();
        if stored.is_empty() {
            return Err(AdmitOutcome::IdentityChanged);
        }
        let live = (self.prims.member_tag)(key.hwnd);
        if !crate::native_guards::visible_lifetime_ok(&stored, live.as_deref()) {
            return Err(AdmitOutcome::IdentityChanged);
        }
        Ok(())
    }

    /// Fresh fullscreen-foreground veto before an unsafe write: a live
    /// fullscreen foreground (or an unreadable one, fail closed) that is not
    /// the write target blocks, exactly like the legacy geometry/focus
    /// fences. Verified managed overlays bypass like a managed maximize.
    pub(super) fn write_vetoed(&mut self, hwnd: u64) -> bool {
        let fg = (self.prims.foreground)();
        if fg == 0 || fg == hwnd {
            return false;
        }
        match (self.prims.observe)(fg, self.me, self.fulls, &mut self.tokens) {
            Ok(w) => w.facts.captionless_fullscreen,
            Err(_) => true,
        }
    }

    /// Focus-only fullscreen-foreground read with one narrow same-pass
    /// path: when the foreground is the departure this actuator instance
    /// just hid in its nonactivating switch (entry foreground, committed
    /// hide, still invisible), hidden facts are read fresh and run through
    /// the same fullscreen plus focus-eligibility predicate as a visible
    /// read. Anything else unreadable still vetoes, and frame writes keep
    /// the strict [`Self::write_vetoed`] unknown veto.
    ///
    /// Ownership for the same-pass departure rests on the ephemeral record
    /// plus live rechecks, not on any older ledger entry: the hide commit
    /// verified the product nonce against the claim before posting (see the
    /// hide claim path), the record exists only in this `LiveNative`
    /// lifetime, and this lane additionally requires the exact committed
    /// claim shape, full live process identity, the current
    /// visible-membership tag, continued invisibility, and the foreground
    /// still naming the same window before the setter runs.
    pub(super) fn focus_write_vetoed(&mut self, hwnd: u64) -> bool {
        // Armed only by the effect-bound selected lane for the dispatch
        // immediately around this call (see
        // `focus_window_traced_selected`); every other path reads false.
        let arrival = self.selection_arrival_armed;
        let fg = (self.prims.foreground)();
        let gate_identity = if fg == 0 {
            "none"
        } else if fg == hwnd {
            "target"
        } else {
            "other"
        };
        if fg == 0 || fg == hwnd {
            return false;
        }
        if let Ok(w) = (self.prims.observe)(fg, self.me, self.fulls, &mut self.tokens) {
            // Exact-desktop selection-arrival exception: a readable
            // fullscreen foreground that proves to be the live verified
            // desktop passes (proof stored for the pre-actuation recheck).
            // Anything unproven vetoes below exactly as before.
            if w.facts.captionless_fullscreen
                && arrival
                && let Some(proof) = self.prove_exact_desktop(fg, &w)
            {
                self.desktop_proof = Some(proof);
                return false;
            }
            let vetoed = w.facts.captionless_fullscreen;
            // Trace-armed veto-only stash: passes and off-trace calls
            // store nothing (no exe allocation, detail stays `None`).
            if vetoed && self.trace {
                self.focus_veto_detail = Some(FocusWriteVetoDetail {
                    gate_identity,
                    kind: "readable-fullscreen",
                    readable: true,
                    shell: Some(w.facts.shell_kind.is_membership_shell()),
                    fullscreen: Some(w.facts.captionless_fullscreen),
                    visible: Some(w.facts.visible),
                    exe: exe_basename(&w.identity.exe_path),
                });
            }
            return vetoed;
        }
        // Hidden lane, same-pass departure only. A newly visible
        // foreground never rides here (its visible read above decided).
        // Every veto below records `unreadable` until the foreground
        // proves to be the known same-pass departure HWND; from there
        // every reject records `hidden-departure`. All stashes are
        // trace-armed veto-only (see above).
        if (self.prims.is_visible)(fg) {
            // Visible yet unreadable (elevated/foreign-session analogue):
            // the gate's own visibility read rides the detail.
            self.note_focus_veto(|| FocusWriteVetoDetail {
                gate_identity,
                kind: "unreadable",
                readable: false,
                visible: Some(true),
                ..FocusWriteVetoDetail::default()
            });
            return true;
        }
        let Some((dep_key, dep_expected)) = self.na_hidden_departure.clone() else {
            self.note_focus_veto(|| FocusWriteVetoDetail {
                gate_identity,
                kind: "unreadable",
                readable: false,
                visible: Some(false),
                ..FocusWriteVetoDetail::default()
            });
            return true;
        };
        if fg != dep_key.hwnd {
            self.note_focus_veto(|| FocusWriteVetoDetail {
                gate_identity,
                kind: "unreadable",
                readable: false,
                visible: Some(false),
                ..FocusWriteVetoDetail::default()
            });
            return true;
        }
        let hidden_veto = || FocusWriteVetoDetail {
            gate_identity,
            kind: "hidden-departure",
            readable: false,
            // Gate-time visibility from the existing decision read above
            // (`is_visible` was false on entry here), never a new probe.
            visible: Some(false),
            ..FocusWriteVetoDetail::default()
        };
        let Some(expected) = self.member_identity.get(&dep_key).cloned() else {
            self.note_focus_veto(hidden_veto);
            return true;
        };
        if expected != dep_expected {
            self.note_focus_veto(hidden_veto);
            return true;
        }
        let Some(record) = self.hidden_claims.get(&dep_key).cloned() else {
            self.note_focus_veto(hidden_veto);
            return true;
        };
        if !crate::model::valid_claim_tag(&record.claim.tag)
            || record.claim.hwnd != dep_key.hwnd
            || record.claim.process.pid != dep_key.pid
            || record.claim.process.process_creation != dep_key.creation
        {
            self.note_focus_veto(hidden_veto);
            return true;
        }
        if !self.identity_ok(&dep_key, &expected) || !self.lifetime_ok(&dep_key) {
            self.note_focus_veto(hidden_veto);
            return true;
        }
        let w = match (self.prims.observe_hidden)(fg, self.me, self.fulls, &mut self.tokens) {
            Ok(w) => w,
            Err(_) => {
                self.note_focus_veto(hidden_veto);
                return true;
            }
        };
        // The hidden read landed: its facts (shell/fullscreen/
        // visibility/exe basename) ride only an actual traced refusal,
        // built lazily here from the already-read `w` with no re-read.
        // `readable` stays the visible-lane readability (false here).
        let hidden_facts = || FocusWriteVetoDetail {
            gate_identity,
            kind: "hidden-departure",
            readable: false,
            shell: Some(w.facts.shell_kind.is_membership_shell()),
            fullscreen: Some(w.facts.captionless_fullscreen),
            // Gate-time visibility from the existing decision read, not
            // the hidden read: `is_visible` was false on entry here.
            visible: Some(false),
            exe: exe_basename(&w.identity.exe_path),
        };
        if w.hwnd != dep_key.hwnd
            || w.identity.pid != dep_key.pid
            || w.identity.process_creation != dep_key.creation
            || w.identity.exe_path != expected.exe_path
            || w.identity.user_sid != expected.user_sid
            || w.identity.session_id != expected.session_id
        {
            self.note_focus_veto(hidden_facts);
            return true;
        }
        if self
            .stored_tag(&dep_key)
            .is_some_and(|stored| w.member_tag.as_deref().is_none_or(|live| live != stored))
        {
            self.note_focus_veto(hidden_facts);
            return true;
        }
        if w.facts.captionless_fullscreen {
            self.note_focus_veto(hidden_facts);
            return true;
        }
        // Hidden is expected here, so the focus-eligibility predicate runs
        // with visible coerced: cloaked, elevated, shell, tool, owned,
        // dialog, no-activate, or minimized still veto.
        let mut facts = w.facts;
        facts.visible = true;
        if crate::tiling::classify_focus(&facts).is_err() {
            self.note_focus_veto(hidden_facts);
            return true;
        }
        // Finish rechecks against a foreign reappearance between the entry
        // read and the hidden read: still invisible, foreground still the
        // same window, identity still live.
        if (self.prims.is_visible)(fg)
            || (self.prims.foreground)() != fg
            || (self.prims.window_pid)(fg) != dep_key.pid
            || !self.identity_ok(&dep_key, &expected)
        {
            self.note_focus_veto(hidden_facts);
            return true;
        }
        false
    }

    /// Exact-desktop proof for the selection-arrival exception (user
    /// 2026-10-27): the fresh foreground must equal the nonzero live shell
    /// handle, with live-proven shell process identity/lifetime
    /// (HWND/PID/creation agreement across the gate's own reads), matching
    /// owner user/session, and the system-shell executable. Observed
    /// class/shell/fullscreen facts are corroborative only and never decide:
    /// only this proof passes. Any mismatch or unreadable verification
    /// fails closed (`None`).
    fn prove_exact_desktop(
        &mut self,
        gate_fg: u64,
        gate_obs: &super::super::ObservedWindow,
    ) -> Option<DesktopProof> {
        // The gate's own observation must name the gate foreground: a
        // mismatched observed HWND never proves, however well its identity
        // reads.
        if gate_obs.hwnd != gate_fg {
            return None;
        }
        // Fast-path skip before the slow reads below; the final bracket at
        // the end decides.
        let shell = (self.prims.shell_window)();
        if shell == 0 || shell != gate_fg {
            return None;
        }
        if (self.prims.foreground)() != gate_fg {
            return None;
        }
        let pid = (self.prims.window_pid)(gate_fg);
        if pid == 0 {
            return None;
        }
        let ident = (self.prims.process_identity)(gate_fg)?;
        if ident.pid != pid || ident.process_creation.is_empty() {
            return None;
        }
        // HWND/PID/creation agreement across the gate's own reads: a
        // recycled handle or drifted observation never proves.
        if gate_obs.identity.pid != pid
            || gate_obs.identity.process_creation != ident.process_creation
            || gate_obs.identity.exe_path != ident.exe_path
            || gate_obs.identity.user_sid != ident.user_sid
            || gate_obs.identity.session_id != ident.session_id
        {
            return None;
        }
        if ident.user_sid != self.me.user_sid || ident.session_id != self.me.session_id {
            return None;
        }
        let expected = (self.prims.system_shell_path)()?;
        if !crate::lifecycle::exe_paths_equal(&ident.exe_path, &expected) {
            return None;
        }
        // Final bracket after the slow reads above: the shell handle, the
        // foreground, and the HWND-to-PID mapping must still agree. No
        // atomicity is claimed (the host may still race past this point;
        // the pre-actuation recheck guards that), but no known-slow read sits
        // past this check.
        if (self.prims.foreground)() != gate_fg
            || (self.prims.shell_window)() != gate_fg
            || (self.prims.window_pid)(gate_fg) != pid
        {
            return None;
        }
        Some(DesktopProof {
            fg: gate_fg,
            pid,
            creation: ident.process_creation,
        })
    }

    /// Fresh exact-desktop re-proof for the pre-actuation stability recheck:
    /// same proof as [`Self::prove_exact_desktop`] against a fresh gate
    /// observation (never the stale gate read). `None` fails closed.
    pub(super) fn reprove_exact_desktop(&mut self) -> Option<DesktopProof> {
        let shell = (self.prims.shell_window)();
        if shell == 0 {
            return None;
        }
        let fg = (self.prims.foreground)();
        if fg == 0 || fg != shell {
            return None;
        }
        let gate_obs = (self.prims.observe)(fg, self.me, self.fulls, &mut self.tokens).ok()?;
        if !gate_obs.facts.captionless_fullscreen {
            return None;
        }
        self.prove_exact_desktop(fg, &gate_obs)
    }

    /// Trace-gated veto stash: the builder runs only when trace is
    /// armed, so off-trace calls neither build the payload (no exe
    /// allocation) nor store anything. Callers must pass the builder
    /// itself, never a prebuilt value: arguments evaluate first.
    pub(super) fn note_focus_veto(&mut self, build: impl FnOnce() -> FocusWriteVetoDetail) {
        if self.trace {
            self.focus_veto_detail = Some(build());
        }
    }

    /// Live move/size veto independent of the hook queue: the target or
    /// foreground thread runs a move/size modal loop, or the probe is
    /// unreadable (fail closed).
    pub(super) fn move_size_vetoed(&mut self, target: u64) -> bool {
        let fg = (self.prims.foreground)();
        let mut hwnds = [target, fg];
        if hwnds[0] == hwnds[1] {
            hwnds[1] = 0;
        }
        for hwnd in hwnds {
            if hwnd == 0 {
                continue;
            }
            match (self.prims.move_size)(hwnd) {
                Some(false) => continue,
                _ => return true,
            }
        }
        false
    }

    /// Screen-affinity arrival: the live frame sits on the desired wire
    /// output through the mechanical device map. Plain visibility never
    /// proves cross-output arrival.
    pub(super) fn affinity_of(&self, rect: &Rect) -> Option<String> {
        let device = super::super::directional_resolution::output_for_rect(&self.areas, rect);
        self.output_tokens.get(&device).cloned()
    }

    /// Expected live visibility for one desired home: sticky members stay
    /// visible everywhere; iconic minimized reads through elsewhere;
    /// otherwise visible exactly when the desired workspace is the
    /// desired view on its output.
    pub(super) fn expected_visible(&self, key: &WindowKey, desired: &(String, String)) -> bool {
        if self.sticky_of(key) {
            return true;
        }
        self.core_views
            .get(desired.0.as_str())
            .is_some_and(|view| view == &desired.1)
    }

    /// Desired-arrival proof for one token under full identity/lifetime
    /// gates (checked by the caller): the live native state matches the
    /// desired home exactly. Tiled targets require the exact desired
    /// frame on the desired output (a lying setter or a held app size
    /// proves nothing); membership-only targets (no frame entry: floats,
    /// sticky, overlays) prove through visibility plus the proven view;
    /// hidden desires prove through the hide-claim ledger plus continued
    /// invisibility. The bootstrap first binding arrives here: no prior
    /// proven receipt is required, only fresh live evidence equalling
    /// desire. Never an echo: any gap holds unknown.
    fn desired_arrival(&mut self, key: &WindowKey, token: &str) -> Option<(String, String)> {
        let desired = self.core_homing.get(token)?.clone();
        if (self.prims.is_iconic)(key.hwnd) {
            return Some(desired);
        }
        let hidden = self.committed_hidden(key);
        let visible = (self.prims.is_visible)(key.hwnd);
        let expected = self.expected_visible(key, &desired);
        if hidden {
            if visible || expected {
                return None;
            }
            return Some(desired);
        }
        if visible != expected {
            return None;
        }
        if !visible {
            // Unhidden yet invisible with no ledger explanation (cloaked,
            // occluded, minimized omission): fail closed, never proof.
            return None;
        }
        if self.sticky_of(key) {
            return Some(desired);
        }
        if let Some(target) = self.desired_frames.get(token).copied() {
            let live = self.read_frame(token)?;
            if live != target {
                return None;
            }
            if self.affinity_of(&live).as_deref() != Some(desired.0.as_str()) {
                return None;
            }
            return Some(desired);
        }
        // Membership-only tiled arrival (redirect lane, no published
        // frame): the live frame must sit on the desired output AND the
        // proven view must name the workspace. Plain visibility never
        // proves cross-output arrival; floats preserve their frame by
        // design and settle through the membership-only path instead
        // (never here: their affinity names the source).
        let live = self.read_frame(token)?;
        if self.affinity_of(&live).as_deref() != Some(desired.0.as_str()) {
            return None;
        }
        if self.read_view(&desired.0).as_deref() == Some(desired.1.as_str()) {
            return Some(desired);
        }
        None
    }

    /// Visibility-consistent homing: the retained proven homing where
    /// live visibility still agrees with it (hidden iff actually
    /// invisible; iconic minimized reads through), else the desired
    /// arrival proof when the live state already matches the target
    /// (bootstrap first binding and post-effect arrival). Any mismatch
    /// is unknown (hold), never a fabricated receipt. Desired core
    /// targets never prove by echo: only exact fresh evidence proves.
    pub(super) fn proven_homing(
        &mut self,
        key: &WindowKey,
        token: &str,
    ) -> Option<(String, String)> {
        // Prefer the desired arrival proof while a flight is outstanding:
        // after the effect lands, the live state names the target while
        // the retained map still names the source until the caller
        // merges the proven transfer.
        if let Some(desired) = self.core_homing.get(token).cloned()
            && Some(&desired) != self.proven_homing.get(token)
            && let Some(arrived) = self.desired_arrival(key, token)
            && arrived == desired
        {
            return Some(desired);
        }
        let homing = self.proven_homing.get(token)?.clone();
        // Steady-state tiled exactness: a visible proven home with a
        // frame target still requires the exact live frame on the
        // proven output, so external geometry drift holds instead of
        // echoing a stale receipt while the frame phase reconverges.
        // The arrival path above already proved the desired case.
        let hidden = self.committed_hidden(key);
        if (self.prims.is_iconic)(key.hwnd) {
            return Some(homing);
        }
        let visible = (self.prims.is_visible)(key.hwnd);
        if hidden == visible {
            return None;
        }
        if !hidden
            && visible
            && !self.sticky_of(key)
            && let Some(target) = self.desired_frames.get(token).copied()
            && self.core_homing.get(token).is_some_and(|d| d == &homing)
        {
            let live = self.read_frame(token)?;
            if live != target || self.affinity_of(&live).as_deref() != Some(homing.0.as_str()) {
                return None;
            }
        }
        Some(homing)
    }

    /// Commit one hide: admit, post the claim, then record the mechanical
    /// hide claim at commit exactly like the legacy phases. The logical
    /// homing stays core-owned (the next applied reply projects it);
    /// visibility proof afterwards decides the receipt.
    pub(super) fn commit_hide(
        &mut self,
        key: &WindowKey,
        expected: &ProcessIdentity,
        iconic: bool,
    ) -> Result<(), AdmitOutcome> {
        self.commit_hide_with(key, expected, iconic, HidePost::Pumped)
    }

    /// Choose the hide post after the exact-lifetime and claim gates.
    ///
    /// An existing claim for this exact membership is reused, never
    /// re-admitted: a still-unconfirmed claim keeps the exact record
    /// (original frame seed and iconic preimage) and skips the repost
    /// while the original post is outstanding; a confirmed claim skips
    /// nonce admission and routes the reusable claim to the same product
    /// hide callback with the chosen post mode. The returned claim is
    /// retained exactly as the product layer marked it, so an accepted
    /// but unconfirmed hide stays registered while the window may yet
    /// read visible; visibility proof afterwards decides the receipt,
    /// never this commit.
    pub(super) fn commit_hide_with(
        &mut self,
        key: &WindowKey,
        expected: &ProcessIdentity,
        iconic: bool,
        post: HidePost,
    ) -> Result<(), AdmitOutcome> {
        self.admit_gates(key, expected)?;
        if !self.identity_ok(key, expected) {
            return Err(AdmitOutcome::IdentityChanged);
        }
        let existing = self.hidden_claims.get(key).cloned();
        if existing
            .as_ref()
            .is_some_and(|record| record.claim.hide_uncertain)
        {
            // Original post still outstanding: no repost, no admission,
            // and no fresh seed or iconic preimage replaces the original.
            return Ok(());
        }
        // Fresh proven frame for the hidden snapshot cache: the
        // exact-lifetime physical frame read before the hide post makes it
        // unreadable. Identity and lifetime already proved above; a failed
        // read keeps the existing fallback (nothing fabricated).
        let seed_frame = (self.prims.observe)(key.hwnd, self.me, self.fulls, &mut self.tokens)
            .ok()
            .filter(|w| {
                w.hwnd == key.hwnd
                    && w.identity.pid == key.pid
                    && w.identity.process_creation == key.creation
            })
            .map(|w| w.visible);
        let claim = match existing {
            // Same confirmed claim: the nonce is already ours, so admission
            // is skipped and the reusable claim routes to the callback.
            Some(record) => record.claim,
            None => {
                let stored = self.stored_tag(key).unwrap_or_default().to_owned();
                let topmost = (self.prims.read_topmost)(key.hwnd).ok_or(AdmitOutcome::Refused)?;
                let allow_topmost = crate::product_hide::project_topmost_hide_allowed(
                    self.above_prior_topmost(key),
                    topmost,
                );
                (self.prims.admit)(key.hwnd, self.me, expected, &stored, allow_topmost)?
            }
        };
        let hide = match post {
            HidePost::Pumped => self.prims.hide_claim,
            HidePost::ReleaseForeground if (self.prims.foreground)() == key.hwnd => {
                // Hiding with SWP_NOACTIVATE can leave this now-invisible
                // HWND as native foreground. With no arrival grant to
                // preserve, use the ordinary SW_HIDE transition only for
                // the live departing foreground, not for bystanders.
                self.prims.hide_claim
            }
            HidePost::Nonactivating | HidePost::ReleaseForeground => self.prims.hide_claim_na,
        };
        // Trace-armed sink only: unarmed passes `None` so the native post
        // records nothing and skips the clock. Early vetos above return
        // before any post, so no record is ever inferred.
        let (store, me, dir, hide_fn) = (self.store, self.me, self.dir, hide);
        let sink: Option<&mut VisibilityPostTrace> = if self.trace {
            Some(&mut self.vis_posts)
        } else {
            None
        };
        let committed = hide_fn(store, me, &claim, dir, sink).map_err(|message| {
            if message.starts_with("absent:") {
                AdmitOutcome::OriginVanished
            } else if message.starts_with("uncertain:") {
                AdmitOutcome::Uncertain
            } else {
                AdmitOutcome::Refused
            }
        })?;
        self.hidden_claims.insert(
            key.clone(),
            HiddenRecord {
                claim: committed,
                iconic,
            },
        );
        if let Some(frame) = seed_frame {
            self.hidden_seeds.push((key.clone(), frame));
        }
        Ok(())
    }

    /// Commit one reveal against the stored claim; the claim record leaves
    /// only at commit. A retired (verifiably gone) window still clears its
    /// caches without writes. Logical homing stays core-owned throughout.
    pub(super) fn commit_reveal(
        &mut self,
        key: &WindowKey,
        expected: &ProcessIdentity,
    ) -> Result<(), AdmitOutcome> {
        self.commit_reveal_with(key, expected, false).map(|_| ())
    }

    /// Mode-parameterized reveal; `true` takes the nonactivating lane.
    /// Every call with a committed hide claim is recorded as one genuine
    /// hide→show attempt; the resulting row carries the honest categorical
    /// outcome (`revealed`/`retired`/`refused`/`uncertain`), never the raw
    /// product error text. A call with no claim is a no-op and records
    /// nothing.
    ///
    /// A still-unconfirmed claim whose window yet reads visible holds
    /// uncertain under exact identity/lifetime proof: the claim stays
    /// registered and no product reveal runs, so a late-landing hide can
    /// never strand a spent show. Once the window reads hidden the
    /// ordinary reveal path runs unchanged.
    pub(super) fn commit_reveal_with(
        &mut self,
        key: &WindowKey,
        expected: &ProcessIdentity,
        nonactivating: bool,
    ) -> Result<bool, AdmitOutcome> {
        let record = self.hidden_claims.get(key).cloned();
        let Some(record) = record else {
            // Nothing hidden: no native effect.
            return Ok(false);
        };
        let result = if record.claim.hide_uncertain
            && crate::model::valid_claim_tag(&record.claim.tag)
            && record.claim.hwnd == key.hwnd
            && record.claim.process.pid == key.pid
            && record.claim.process.process_creation == key.creation
            && self.identity_ok(key, expected)
            && self.lifetime_ok(key)
            && (self.prims.is_visible)(key.hwnd)
        {
            Err(AdmitOutcome::Uncertain)
        } else {
            self.reveal_claim(key, expected, nonactivating, &record)
        };
        let (outcome, detail) = match result {
            Ok(true) => ("revealed", None),
            Ok(false) => ("retired", Some("absent")),
            Err(AdmitOutcome::IdentityChanged) => ("refused", Some("identity-stale")),
            Err(AdmitOutcome::Refused) => ("refused", Some("reveal-refused")),
            Err(AdmitOutcome::Uncertain) => ("uncertain", Some("reveal-uncertain")),
            Err(AdmitOutcome::OriginVanished) => ("retired", Some("origin-vanished")),
        };
        self.reveals.push(RevealRecord {
            token: self.member_tokens.get(key).cloned(),
            outcome,
            detail,
            phase: None,
            mono_ms: super::super::trace::log_mono_ms(),
        });
        result
    }

    /// Identity-fenced reveal actuation for one committed claim. `Ok(true)`
    /// means the product reveal posted (or proved already visible); `Ok(false)`
    /// retires a verifiably absent claim; errors keep the claim for the
    /// caller's hold.
    fn reveal_claim(
        &mut self,
        key: &WindowKey,
        expected: &ProcessIdentity,
        nonactivating: bool,
        record: &HiddenRecord,
    ) -> Result<bool, AdmitOutcome> {
        // Scope/hosted-exempt by design: vetoing a committed-claim reveal could strand a window we hid; identity+claim proof still gates.
        if !self.identity_ok(key, expected) {
            return Err(AdmitOutcome::IdentityChanged);
        }
        let iconic = record.iconic || (self.prims.is_iconic)(key.hwnd);
        let reveal = if nonactivating {
            self.prims.reveal_claim_na
        } else {
            self.prims.reveal_claim
        };
        let (store, me, reveal_fn) = (self.store, self.me, reveal);
        let sink: Option<&mut VisibilityPostTrace> = if self.trace {
            Some(&mut self.vis_posts)
        } else {
            None
        };
        let outcome = reveal_fn(store, me, &record.claim, iconic, sink);
        match outcome {
            Ok(outcome) => {
                self.hidden_claims.remove(key);
                Ok(outcome == Revealed::Shown)
            }
            Err(message) => {
                if message.starts_with("absent:") {
                    self.hidden_claims.remove(key);
                    Ok(false)
                } else if message.starts_with("uncertain:") {
                    Err(AdmitOutcome::Uncertain)
                } else {
                    Err(AdmitOutcome::Refused)
                }
            }
        }
    }

    /// Retained proven homing for one token, if any. Never the desired core
    /// target.
    pub(super) fn committed_homing(&self, token: &str) -> Option<(String, String)> {
        self.proven_homing.get(token).cloned()
    }

    /// Non-sticky committed members homed to one output, from the core
    /// projection (inverted per pass).
    pub(super) fn output_members(&self, output: &str) -> Vec<(String, String, WindowKey)> {
        let mut out = Vec::new();
        for (token, (member_out, ws)) in &self.core_homing {
            if member_out != output {
                continue;
            }
            let Some(key) = self.key_of(token) else {
                continue;
            };
            if self.sticky_of(&key) {
                continue;
            }
            out.push((token.clone(), ws.clone(), key));
        }
        out.sort();
        out
    }

    /// Staged hide-only half of [`Self::switch_view_inner`]: commits
    /// leaving-window hides through the same lane without revealing
    /// arrivals, recording the same-pass nonactivating departure record
    /// for the focus lane. Returns `(ambiguous, refused)`; the caller maps
    /// it to the `Result` shape and re-reads proof instead of trusting the
    /// setter booleans.
    fn hide_departures(
        &mut self,
        output: &str,
        logical: &str,
        nonactivating: bool,
    ) -> (bool, bool) {
        let leaving: Vec<(WindowKey, ProcessIdentity)> = self
            .core_homing
            .iter()
            .filter(|(_, (member_out, ws))| member_out == output && ws != logical)
            .filter_map(|(token, _)| {
                let key = self.key_of(token)?;
                if self.sticky_of(&key) {
                    return None;
                }
                let identity = self.member_identity.get(&key).cloned()?;
                Some((key, identity))
            })
            .collect();
        let mut ambiguous = false;
        let mut refused = false;
        // Same-pass departure record for the focus lane: only the entry
        // foreground hidden by this nonactivating switch, only on a
        // successful commit that still reads invisible. Pumped switches
        // never record.
        let entry_fg = nonactivating.then(|| (self.prims.foreground)());
        for (key, expected) in &leaving {
            if self.committed_hidden(key) {
                continue;
            }
            let iconic = (self.prims.is_iconic)(key.hwnd);
            let post = if nonactivating {
                HidePost::Nonactivating
            } else {
                HidePost::Pumped
            };
            match self.commit_hide_with(key, expected, iconic, post) {
                Ok(()) => {
                    if nonactivating
                        && Some(key.hwnd) == entry_fg
                        && !(self.prims.is_visible)(key.hwnd)
                    {
                        self.na_hidden_departure = Some((key.clone(), expected.clone()));
                    }
                }
                Err(AdmitOutcome::Refused) | Err(AdmitOutcome::OriginVanished) => {
                    refused = true;
                }
                Err(_) => {
                    ambiguous = true;
                }
            }
        }
        (ambiguous, refused)
    }

    /// Staged reveal-only half of [`Self::switch_view_inner`]: commits
    /// entering-window reveals through the same lane without hiding
    /// departures. Returns the same `(ambiguous, refused)` outcome shape as
    /// [`Self::hide_departures`]; the caller re-reads arrival proof instead
    /// of trusting the setter booleans.
    fn reveal_entering(
        &mut self,
        output: &str,
        logical: &str,
        nonactivating: bool,
    ) -> (bool, bool) {
        let entering: Vec<(WindowKey, ProcessIdentity)> = self
            .core_homing
            .iter()
            .filter(|(_, (member_out, ws))| member_out == output && ws == logical)
            .filter_map(|(token, _)| {
                let key = self.key_of(token)?;
                if !self.hidden_claims.contains_key(&key) {
                    return None;
                }
                let identity = self.member_identity.get(&key).cloned()?;
                Some((key, identity))
            })
            .collect();
        let mut ambiguous = false;
        let mut refused = false;
        for (key, expected) in &entering {
            match self.commit_reveal_with(key, expected, nonactivating) {
                Ok(_) => {}
                Err(AdmitOutcome::Refused) | Err(AdmitOutcome::OriginVanished) => {
                    refused = true;
                }
                Err(_) => {
                    ambiguous = true;
                }
            }
        }
        (ambiguous, refused)
    }

    /// Shared view-batch core; only the hide/reveal lane differs.
    /// Full native view proof still gates the caller exactly as before.
    pub(super) fn switch_view_inner(
        &mut self,
        output: &str,
        logical: &str,
        nonactivating: bool,
    ) -> Result<bool, ()> {
        if (self.prims.hook_pending)() {
            return Err(());
        }
        if !self
            .core_rings
            .get(output)
            .is_some_and(|ring| ring.iter().any(|id| id == logical))
        {
            return Ok(false);
        }
        if self
            .proven_views
            .get(output)
            .is_some_and(|view| view == logical)
            && self.read_view(output).as_deref() == Some(logical)
        {
            return Ok(true);
        }
        let (hide_ambiguous, hide_refused) = self.hide_departures(output, logical, nonactivating);
        let (reveal_ambiguous, reveal_refused) =
            self.reveal_entering(output, logical, nonactivating);
        if hide_ambiguous || reveal_ambiguous {
            return Err(());
        }
        if hide_refused || reveal_refused {
            return Ok(false);
        }
        Ok(true)
    }

    /// Trace-only refusal detail for one `Ok(false)` pre-primitive focus
    /// veto (scope, hosted child, focus classification, focus-write veto,
    /// move/size veto).
    /// Returns the default (all-`None`) record when trace is off (suppressed:
    /// no diagnostic native read), else the gate plus non-sensitive safe
    /// state: the observed target visibility/cloak at dispatch, the
    /// hide-claim ledger at dispatch, and the foreground identity class
    /// (`none` when no foreground, `target` when it already names the
    /// refused target HWND, `other` otherwise). The single foreground sample
    /// is a post-veto HWND relation only, never a gate and never proof of
    /// arrival; the vetos already decided before this records why, and the
    /// one read is the only added probing (success and off-trace paths run
    /// none). The `focus-write-veto` gate additionally replays the veto's
    /// own gate-time attribution (relation, kind, readability, shell,
    /// fullscreen, visibility, exe basename) from the veto's decision
    /// reads: no new probe, and the gate-time relation may differ from the
    /// post-veto sample above when the foreground raced between them.
    /// Never a behavior input.
    pub(super) fn focus_refusal_diag(
        &mut self,
        gate: &'static str,
        reason: Option<&'static str>,
        key: &WindowKey,
        w: &super::super::ObservedWindow,
    ) -> super::super::world_diff::FocusCallDiag {
        use super::super::world_diff::FocusCallDiag;
        if !self.trace {
            return FocusCallDiag::default();
        }
        let fg = (self.prims.foreground)();
        let fg_identity = if fg == 0 {
            "none"
        } else if fg == key.hwnd {
            "target"
        } else {
            "other"
        };
        let mut diag = FocusCallDiag {
            refusal_gate: Some(gate),
            refusal_reason: reason,
            target_visible: Some(w.facts.visible),
            target_cloaked: Some(w.facts.cloaked),
            target_hidden: Some(self.committed_hidden(key)),
            fg_identity: Some(fg_identity),
            // True when this call passed the foreground-fullscreen veto
            // through the desktop exception but refused at this gate (a
            // later gate or the pre-actuation stability recheck).
            desktop_exception: self.desktop_proof.is_some(),
            ..FocusCallDiag::default()
        };
        if gate == "focus-write-veto"
            && let Some(detail) = self.focus_veto_detail.take()
        {
            diag.fg_gate_identity = Some(detail.gate_identity);
            diag.fg_veto_kind = Some(detail.kind);
            diag.fg_readable = Some(detail.readable);
            diag.fg_shell = detail.shell;
            diag.fg_fullscreen = detail.fullscreen;
            diag.fg_visible = detail.visible;
            diag.fg_exe = detail.exe;
        }
        diag
    }
}
