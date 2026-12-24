//! Pure core derivation of per-window classification from raw nullable
//! [`WindowFact`](crate::world_report::WindowFact) inputs.
//!
//! The adapter reports raw native facts with unknowns preserved; the core
//! owns every membership verdict, explicit overrides, born latches, and
//! last-known frames. This module maps one raw fact to one
//! [`ClassifiedWindow`] carrier. The session layer decides admission from
//! these carriers (explicit tile/float overrides and retained tile state
//! ride the inputs; resizable is carried without ever becoming an admission
//! input).
//!
//! Predicate states per input: `Applicable` (supported and known),
//! `Skipped` (listed in `unavailable_facts`: the gate does not apply and a
//! `false` default feeds only that gate, never a verdict), and `UnknownHold`
//! (supported but null: the dependent classification holds narrowly, never
//! a silent default). Available `managed=false` excludes host-unmanaged
//! candidates; supported-null `managed` holds. `privileged`, `toolWindow`,
//! and `activationInhibited` known-true refuse on the safety gate;
//! supported-null holds. `owned` known-true refuses alone (existing host
//! safety gate); supported-null `owned` holds.
//! Transient/modal and dialog/sheet/utility/splash kinds float; a
//! transient/modal unknown holds only while no independent float origin
//! (the other known-true predicate, or a dialog/sheet/utility/splash kind)
//! already proves float, and skipped inputs default false (tile). A null
//! layer holds only the non-float candidate the layer gate would actually
//! judge.
//!
//! Shell rules (no metadata-self exemption or heuristic): `Desktop` and
//! `Dock` kinds refuse membership, with precedence over holds, and
//! suppress the foreground border regardless of `shellSurface` support.
//! For other kinds, a supported `shellSurface` that is not known-false
//! (`Some(true)` or supported-null) suppresses only the border (signal
//! only: never membership, floating, or fit-exclusion input; consumed
//! by the foreground-border policy); known-false and declared-
//! unavailable values have no shell effect. Class and executable text
//! carry no shell authority, and no class value holds classification:
//! `Dialog` kind floats uniformly like the other float kinds, subject
//! only to the ordinary safety holds/exclusions. Activation policy
//! `accessory`/`prohibited` refuses; a nonordinary (nonzero) layer refuses
//! only after the recognized float exceptions. Process identity excludes
//! only on known equality with this connection's own process id; the
//! window-only absent token is known-not-own and neither excludes nor
//! holds by itself, and a separate process of the same executable is never
//! excluded by identity alone.
//!
//! Already-matched app rules (S3) ride
//! `ClassifyInput::app_rule_action`: `Exclude` joins the refusal
//! gates (precedence over holds, explicit overrides, and sticky) in
//! the existing excluded carrier; `Float` applies only in the final
//! lane after every refusal/hold gate passes, loses to explicit
//! float/tile and sticky intent, and sets the app-rule float origin
//! bit only when it changes an otherwise tiled eligible window to
//! floating (natural, automatic-fixed, and user float provenance
//! unchanged).

use crate::app_rules::AppRuleAction;
use crate::connection::FactName;
use crate::size_hints::{FixedSizePredicate, is_fixed_size_with};
use crate::world_report::{ActivationPolicy, WindowFact, WindowType};

/// Per-fact predicate state: whether one native input feeds its gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PredicateState {
    /// Supported and known: the gate applies to the carried value.
    Applicable(bool),
    /// Listed unavailable: the gate does not apply; `false` feeds only
    /// that gate.
    Skipped,
    /// Supported but null: the dependent classification holds.
    UnknownHold,
}

impl PredicateState {
    /// Resolve one nullable fact against the connection's unavailable list.
    fn resolve(value: Option<bool>, fact: FactName, unavailable: &[FactName]) -> Self {
        if unavailable.contains(&fact) {
            Self::Skipped
        } else {
            match value {
                Some(known) => Self::Applicable(known),
                None => Self::UnknownHold,
            }
        }
    }

    /// Known-true only when applicable and true.
    fn known_true(self) -> bool {
        matches!(self, Self::Applicable(true))
    }

    /// Gate value: applicable carries truth; skipped defaults false. Call
    /// only after ruling out [`Self::UnknownHold`].
    fn gate_or_false(self) -> bool {
        matches!(self, Self::Applicable(true))
    }
}

/// Input for one pure classification: the raw fact, the connection's
/// unavailable facts, the fixed-size predicate, the capability flags, the
/// retained/session context (retained tile membership, automatic fixed
/// float latch, explicit tile override, explicit float), this
/// connection's own process id for own-process exclusion, and the
/// optional already-matched app-rule action.
#[derive(Debug, Clone, Copy)]
pub struct ClassifyInput<'a> {
    pub fact: &'a WindowFact,
    pub unavailable: &'a [FactName],
    pub fixed_predicate: FixedSizePredicate,
    pub maximize_supported: bool,
    pub native_sticky_supported: bool,
    pub retained_tiled: bool,
    pub automatic_fixed: bool,
    pub tile_override: bool,
    pub explicit_float: bool,
    /// Restored semantic sticky intent for this lifetime: a pending
    /// whole sticky-bearing record or committed sticky-prior provenance.
    /// Never an adapter fact projection: raw facts stay the sole public
    /// input and this carrier only proves the sticky float.
    pub semantic_sticky: bool,
    /// Proved PrimaryOnly static-secondary output (positively proved
    /// primary on the incoming report, this fact on a distinct valid
    /// non-held screen): a `sticky: null` there means the native user
    /// pin is unobservable, not unreadable sticky. Lifts only the
    /// sticky-null hold below; it never grants sticky authority and
    /// never rewrites the raw fact to `false`. Semantic sticky intent
    /// still proves the sticky float through `semantic_sticky`.
    pub sticky_unobservable_static_secondary: bool,
    /// Optional already-matched app-rule action (S3): `Exclude`
    /// refuses unconditionally; `Float` floats only an otherwise
    /// tiled eligible window after the refusal/hold gates and below
    /// explicit user float/tile and sticky intent. Identity matching
    /// is the caller's; unmatched windows arrive as `None`.
    pub app_rule_action: Option<AppRuleAction>,
    pub own_process_id: Option<&'a str>,
}

/// Core-derived per-window carrier. The first eight fields feed the
/// existing session/consume lanes under their established meanings;
/// the remaining fields drive engine hold/exclusion behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassifiedWindow {
    /// Float membership: explicit float, float origin (transient, modal,
    /// dialog/sheet/utility/splash kind), or fixed-size admission float.
    pub floating: bool,
    /// Excluded from tiling fit: safety/managed/shell/dialog exclusion
    /// or a held classification. Never set by the border-only signal.
    pub fit_excluded: bool,
    /// Automatic fixed-size float admission origin.
    pub fixed_auto: bool,
    /// Explicit tile override (or retained tile) suppresses the fixed
    /// float.
    pub fixed_suppress: bool,
    /// App-rule float origin (S3): set only when a matched `Float`
    /// action changed this window from tiled to floating in the final
    /// lane. Natural, automatic-fixed, and explicit/sticky floats
    /// never set it.
    pub(crate) app_rule_float: bool,
    /// Preserve retained-tile admission across a rule-only float, without
    /// confusing it with a durable explicit tile override.
    pub(crate) retained_tile_pin: bool,
    /// Fullscreen overlay: only `Some(true)` sets.
    pub overlay_fullscreen: bool,
    /// Maximized overlay: only `Some(true)` sets.
    pub overlay_maximized: bool,
    /// Sticky: only `Some(true)` sticks.
    pub sticky: bool,
    /// Hidden: minimized or host-hidden known-true.
    pub hidden: bool,
    /// A supported-but-unknown necessary input holds the dependent
    /// classification: the engine keeps the retained home with no managed
    /// geometry.
    pub hold: bool,
    /// The only hold is that a grounded detached surface has no Home.
    /// It cannot authorize window effects, but can identify its native Space.
    pub(crate) hold_for_missing_detached_home: bool,
    /// Membership refusal: never a tile or float member.
    pub excluded: bool,
    /// Own-process window: known process equality with this connection
    /// (the window-only absent token is never equality). The engine drops
    /// these facts before closes.
    pub own_excluded: bool,
    /// Border-suppression signal: `Desktop`/`Dock` kind, or (on other
    /// kinds) a supported `shellSurface` that is not known-false. On
    /// other kinds it is presentation-only: never membership, floating,
    /// or fit input by itself. The foreground-border policy consumes it
    /// for fact-backed foregrounds.
    pub border_only: bool,
}

/// Pure classification of one raw window fact. Exclusion (fail closed)
/// takes precedence over hold; hold takes precedence over float/tile.
#[must_use]
pub fn classify_window(input: ClassifyInput<'_>) -> ClassifiedWindow {
    let fact = input.fact;
    let unavailable = input.unavailable;
    let skipped = |name: FactName| unavailable.contains(&name);

    let overlay_fullscreen = fact.fullscreen == Some(true);
    let overlay_maximized = fact.maximized == Some(true);
    // Sticky authority is capability-gated: without nativeSticky no raw
    // value (true or false) authorizes sticky, and grading holds the row
    // narrowly. The gate here keeps a pure-classify bypass from granting
    // that authority. Restored semantic sticky intent (pending whole
    // sticky-bearing records or committed prior provenance) proves sticky
    // independently of the raw fact: it never projects adapter facts and
    // never authorizes native writes, only the sticky float membership.
    let sticky =
        (input.native_sticky_supported && fact.sticky == Some(true)) || input.semantic_sticky;
    let hidden = fact.minimized == Some(true) || fact.host_hidden == Some(true);

    // One process-identity decision: unavailable skips the rule, known
    // equality excludes, the window-only absent token is known-not-own
    // (never excluding or holding by itself), and a supported null with a
    // known own identity holds.
    let (own_excluded, process_hold) = match (
        skipped(FactName::ProcessId),
        input.own_process_id,
        fact.process_id.as_deref(),
    ) {
        (true, _, _) | (false, None, _) => (false, false),
        (false, Some(own), Some(pid)) => (
            pid != crate::connection::ABSENT_PROCESS_ID && own == pid,
            false,
        ),
        (false, Some(_), None) => (false, true),
    };

    // Nullable predicate states for the membership gates.
    let managed = PredicateState::resolve(fact.managed, FactName::Managed, unavailable);
    let privileged = PredicateState::resolve(fact.privileged, FactName::Privileged, unavailable);
    let tool_window = PredicateState::resolve(fact.tool_window, FactName::ToolWindow, unavailable);
    let activation_inhibited = PredicateState::resolve(
        fact.activation_inhibited,
        FactName::ActivationInhibited,
        unavailable,
    );
    let owned = PredicateState::resolve(fact.owned, FactName::Owned, unavailable);
    let transient = PredicateState::resolve(fact.transient, FactName::Transient, unavailable);
    let modal = PredicateState::resolve(fact.modal, FactName::Modal, unavailable);

    // Dialog, sheet, utility, and splash kinds drive the float origin below.
    let float_kind = matches!(
        fact.window_type,
        Some(WindowType::Dialog)
            | Some(WindowType::Sheet)
            | Some(WindowType::Utility)
            | Some(WindowType::Splash)
    );

    // Exclusion gates on known facts (fail closed, precedence over hold).
    let mut excluded = own_excluded;
    if matches!(managed, PredicateState::Applicable(false)) {
        excluded = true;
    }
    if privileged.known_true() || tool_window.known_true() || activation_inhibited.known_true() {
        excluded = true;
    }
    if !skipped(FactName::ActivationPolicy)
        && matches!(
            fact.activation_policy,
            Some(ActivationPolicy::Accessory) | Some(ActivationPolicy::Prohibited)
        )
    {
        excluded = true;
    }
    // `Desktop`/`Dock` refuse membership here, before any hold is
    // consulted: unknown fields cannot soften the kind verdict.
    let desktop_or_dock = matches!(
        fact.window_type,
        Some(WindowType::Desktop) | Some(WindowType::Dock)
    );
    if desktop_or_dock {
        excluded = true;
    }
    // Owned alone excludes (existing host safety gate, no marker needed).
    if owned == PredicateState::Applicable(true) {
        excluded = true;
    }
    // App-rule `Exclude` refuses unconditionally here: explicit
    // overrides and sticky cannot soften it, and the excluded return
    // below still carries the computed own-process and border flags.
    if input.app_rule_action == Some(AppRuleAction::Exclude) {
        excluded = true;
    }

    // Border-suppression signal, presentation only for non-Desktop/Dock
    // kinds: supported `shellSurface` known-true or supported-null
    // suppresses the border (fails closed) without holding or excluding
    // membership; known-false and skipped (declared unavailable) have
    // no shell effect. `Desktop`/`Dock` suppress regardless of support.
    // This flag is never a membership, floating, or fit-exclusion input.
    let border_only =
        desktop_or_dock || (!skipped(FactName::ShellSurface) && fact.shell_surface != Some(false));

    // Float origins (transient, modal, dialog/sheet/utility/splash kind).
    // Evaluated before the layer gate so recognized float exceptions
    // precede it.
    let float_member = transient.gate_or_false() || modal.gate_or_false() || float_kind;

    // Nonordinary layer refuses only after the float origins above.
    if !float_member && !skipped(FactName::Layer) && fact.layer.is_some_and(|layer| layer != 0) {
        excluded = true;
    }

    if excluded {
        return ClassifiedWindow {
            floating: false,
            fit_excluded: true,
            fixed_auto: false,
            fixed_suppress: false,
            app_rule_float: false,
            retained_tile_pin: false,
            overlay_fullscreen,
            overlay_maximized,
            sticky,
            hidden,
            hold: false,
            hold_for_missing_detached_home: false,
            excluded: true,
            own_excluded,
            border_only,
        };
    }

    // Supported-null necessary inputs hold the dependent classification.
    // Skipped (unavailable) inputs already defaulted false in their gates
    // above and never hold. Transient/modal nulls hold only while no
    // independent float origin already proves float membership: a known
    // dialog/sheet kind or the other known-true float predicate makes
    // this null irrelevant to the float verdict (the layer gate below
    // keys off the same proven verdict). Independent safety nulls still
    // hold.
    let mut hold = false;
    for state in [
        managed,
        privileged,
        tool_window,
        activation_inhibited,
        owned,
    ] {
        if state == PredicateState::UnknownHold {
            hold = true;
        }
    }
    if transient == PredicateState::UnknownHold
        && modal != PredicateState::Applicable(true)
        && !float_kind
    {
        hold = true;
    }
    if modal == PredicateState::UnknownHold
        && transient != PredicateState::Applicable(true)
        && !float_kind
    {
        hold = true;
    }
    // Kind is required but nullable: a null kind holds the dependent
    // membership, period. Normal, dialog, sheet, utility, and splash
    // admission is normative (dialog/sheet/utility/splash float as
    // ordinary members); `Desktop`/`Dock` never reach here (excluded
    // above with precedence over holds); every other nonordinary kind is
    // undecided this increment, so those hold narrowly rather than tiling
    // or excluding by default.
    match fact.window_type {
        None
        | Some(WindowType::Menu)
        | Some(WindowType::Tooltip)
        | Some(WindowType::Notification)
        | Some(WindowType::Other) => {
            hold = true;
        }
        // Unreachable: the exclusion return above fires first.
        Some(WindowType::Desktop) | Some(WindowType::Dock) => {}
        Some(WindowType::Normal)
        | Some(WindowType::Dialog)
        | Some(WindowType::Sheet)
        | Some(WindowType::Utility)
        | Some(WindowType::Splash) => {}
    }
    // Activation policy feeds its gate when supported.
    if !skipped(FactName::ActivationPolicy) && fact.activation_policy.is_none() {
        hold = true;
    }
    // Layer feeds its gate only for non-float candidates: the nonordinary
    // layer gate never applies once a recognized float origin already
    // proves float membership, so a null layer holds no proven float.
    if !skipped(FactName::Layer) && fact.layer.is_none() && !float_member {
        hold = true;
    }
    // Unknown hints hold dependent admission/geometry: never a default
    // empty hint set as truth. Hints carry no unavailable-fact name. A
    // proven float origin needs no constraint facts: explicit float,
    // semantic sticky, the automatic-fixed latch, or a known
    // transient/modal/dialog-sheet origin. A native-maximized tile
    // override likewise keeps its reserved tiled base without hint
    // readability: the native overlay owns the frame, so fabricated
    // hints authorize no write. Float/sticky intent dominates the
    // override and fullscreen is excluded; every other candidate holds.
    // The sticky guard is defensive: both consumers already make sticky
    // dominate it. An app-rule `Float` is deliberately absent: it
    // never lifts a hold, so unreadable hints hold even under a
    // matched rule.
    let native_max_override = input.maximize_supported
        && input.tile_override
        && !input.explicit_float
        && !input.semantic_sticky
        && fact.maximized == Some(true)
        && fact.fullscreen == Some(false);
    let membership_without_hints = if input.explicit_float || input.semantic_sticky {
        true
    } else if input.tile_override {
        native_max_override
    } else if input.automatic_fixed {
        true
    } else {
        float_member
    };
    if fact.hints.is_none() && !membership_without_hints {
        hold = true;
    }
    // Unknown action properties hold their dependent action: never a
    // silent false (or, for overlays, true) authority, and never an
    // admission default. Hints, fullscreen, minimized, and host-hidden
    // carry no unavailable-fact names. Maximized and sticky are
    // capability-gated: `maximized: null` with `maximize: false` (macOS
    // provisional contract425) and `sticky: null` with `nativeSticky: false`
    // (composed route) must not hold membership; the unknown overlay then
    // gates only geometry/clear behavior downstream, never admission here.
    // Full action-specific refinement is deferred.
    if fact.fullscreen.is_none() || fact.minimized.is_none() || fact.host_hidden.is_none() {
        hold = true;
    }
    // Sticky null holds with native support (the composed route
    // carries null as the ordinary value). Restored semantic sticky intent
    // is never native read completion, so it never lifts this hold; only
    // `nativeSticky: false` raw null is the normal composed value. The
    // one relaxation is a proved PrimaryOnly static secondary, where
    // null is the ordinary unobservable-pin value: the caller proves
    // that scope from the incoming report and this fact simply does not
    // hold for sticky. An unsupported non-null sticky never authorizes
    // and fails closed here so even a grading bypass grants no
    // sticky/float/tile authority.
    if fact.sticky.is_none()
        && input.native_sticky_supported
        && !input.sticky_unobservable_static_secondary
    {
        hold = true;
    }
    if !input.native_sticky_supported && fact.sticky.is_some() {
        hold = true;
    }
    if fact.maximized.is_none() && input.maximize_supported {
        hold = true;
    }
    // Supported-but-unreadable process identity holds: own-exclusion
    // cannot be decided.
    hold |= process_hold;

    if hold {
        return ClassifiedWindow {
            floating: false,
            fit_excluded: true,
            fixed_auto: false,
            fixed_suppress: false,
            app_rule_float: false,
            retained_tile_pin: false,
            overlay_fullscreen,
            overlay_maximized,
            sticky,
            hidden,
            hold: true,
            hold_for_missing_detached_home: false,
            excluded: false,
            own_excluded,
            border_only,
        };
    }

    // Fixed-size admission is predicate-only (resizable is never an
    // admission input); the retained/session context enforces
    // admission-only. The automatic fixed float latch survives losing
    // hints or a predicate change: explicit float wins, then the explicit
    // tile override, then the latch, then retained tile, then newcomer
    // predicate admission.
    let fixed_now = fact
        .hints
        .is_some_and(|hints| is_fixed_size_with(hints, input.fixed_predicate));
    // Semantic sticky forces a float. A raw native pin alone does not
    // change the ordinary base, and current rules cannot claim its origin.
    let app_float = !sticky && input.app_rule_action == Some(AppRuleAction::Float);
    let (floating, fixed_auto, fixed_suppress, app_rule_float) =
        if input.semantic_sticky || input.explicit_float {
            (true, false, false, false)
        } else if input.tile_override {
            (false, false, true, false)
        } else if input.automatic_fixed {
            (true, true, false, false)
        } else if app_float && !float_member && (input.retained_tiled || !fixed_now) {
            // App-rule provenance only where `Float` itself changes
            // the outcome: a retained tile (whose fixed origin the
            // retained pin suppresses) or a newcomer no other origin
            // floats. Natural, automatic-fixed (latch above, newcomer
            // `fixed_now` below), explicit, and sticky floats keep
            // their provenance.
            (true, false, false, true)
        } else if input.retained_tiled {
            // D2 pin is fixed-hint admission-only: a genuine float origin
            // (transient/modal/dialog-sheet) still floats, never erased by
            // the retained tile. Explicit override and automatic latch keep
            // their priority above.
            if float_member {
                (true, false, false, false)
            } else {
                (false, false, fixed_now, false)
            }
        } else {
            let float_now = float_member || fixed_now;
            (float_now, fixed_now && !float_member, false, false)
        };
    // `fixed_auto` marks the automatic fixed-size origin only (never an
    // explicit or transient float); `fixed_suppress` marks the
    // retained-tile/explicit-tile suppression of that origin. The latch
    // keeps its mark without current fixed proof; every other origin
    // still needs it. A native-maximized override keeps its mark through
    // hint loss so the born-clear gate cannot reclaim the reserved base.
    let latched = input.automatic_fixed && !input.explicit_float && !input.tile_override;
    let fixed_auto = fixed_auto && (fixed_now || latched);
    let fixed_suppress = fixed_suppress && (fixed_now || native_max_override);

    ClassifiedWindow {
        floating,
        fit_excluded: false,
        fixed_auto,
        fixed_suppress,
        app_rule_float,
        retained_tile_pin: input.retained_tiled
            && (app_rule_float || (fixed_suppress && !input.tile_override)),
        overlay_fullscreen,
        overlay_maximized,
        sticky,
        hidden,
        hold: false,
        hold_for_missing_detached_home: false,
        excluded: false,
        own_excluded,
        border_only,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directional::{OutputId, WindowId};
    use crate::geometry::Rect;
    use crate::size_hints::WindowSizeHints;
    use crate::world_report::{NativeWorkspaceFact, VisibilityFact};

    /// Fully known ordinary standard window: every gate input readable,
    /// no float origin, layer 0, regular owner, empty (non-fixed) hints.
    fn ordinary() -> WindowFact {
        WindowFact {
            window: WindowId("win".to_owned()),
            output: Some(OutputId("out-a".to_owned())),
            rect: Some(Rect {
                x: 0,
                y: 0,
                w: 40,
                h: 90,
            }),
            fullscreen: Some(false),
            maximized: Some(false),
            sticky: Some(false),
            minimized: Some(false),
            hints: Some(WindowSizeHints::none()),
            native_workspace: NativeWorkspaceFact::Omitted,
            host_hidden: Some(false),
            privileged: Some(false),
            managed: Some(true),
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
            executable: None,
            process_id: Some("foreign-pid".to_owned()),
            class: None,
            title: None,
            window_type: Some(WindowType::Normal),
            activation_policy: Some(ActivationPolicy::Regular),
            layer: Some(0),
            shell_surface: Some(false),
            fullscreen_owner: None,
            fullscreen_exitable: None,
            suppression_available: None,
            visibility: VisibilityFact {
                visible: Some(true),
                suppression_owned: None,
            },
            detached_surface: None,
            home_seed: None,
        }
    }

    fn classify(fact: &WindowFact) -> ClassifiedWindow {
        classify_with(fact, None, |_| {})
    }

    fn classify_with(
        fact: &WindowFact,
        app_rule_action: Option<AppRuleAction>,
        context: impl for<'c> Fn(&mut ClassifyInput<'c>),
    ) -> ClassifiedWindow {
        let mut input = ClassifyInput {
            fact,
            unavailable: &[],
            fixed_predicate: FixedSizePredicate::BothAxes,
            maximize_supported: true,
            native_sticky_supported: true,
            retained_tiled: false,
            automatic_fixed: false,
            tile_override: false,
            explicit_float: false,
            semantic_sticky: false,
            sticky_unobservable_static_secondary: false,
            app_rule_action,
            own_process_id: Some("test-own-pid"),
        };
        context(&mut input);
        classify_window(input)
    }

    fn assert_tiles(label: &str, c: &ClassifiedWindow) {
        assert!(
            !c.floating
                && !c.fixed_auto
                && !c.app_rule_float
                && !c.excluded
                && !c.hold
                && !c.fit_excluded,
            "{label}: {c:?}"
        );
    }

    fn assert_floats(label: &str, c: &ClassifiedWindow) {
        assert!(
            c.floating && !c.excluded && !c.hold && !c.fit_excluded,
            "{label}: {c:?}"
        );
    }

    fn assert_excluded(label: &str, c: &ClassifiedWindow) {
        assert!(
            c.excluded && c.fit_excluded && !c.floating && !c.hold && !c.app_rule_float,
            "{label}: {c:?}"
        );
    }

    #[test]
    fn axsize_settability_alone_keeps_shared_hint_admission() {
        // macOS projects raw AXSize settability onto core `resizable`;
        // it must never become an admission input in either direction.
        let unsettable = classify(&WindowFact {
            resizable: Some(false),
            ..ordinary()
        });
        let settable = classify(&WindowFact {
            resizable: Some(true),
            ..ordinary()
        });
        assert_eq!(unsettable, settable, "settability alone changed admission");
        assert_tiles("unsettable ordinary hints", &unsettable);

        // The shared admission stays hint-based: pinned min==max hints
        // float as automatic-fixed regardless of settability.
        let fixed = WindowSizeHints {
            min_w: Some(40),
            min_h: Some(90),
            max_w: Some(40),
            max_h: Some(90),
        };
        for resizable in [Some(false), Some(true)] {
            let c = classify(&WindowFact {
                resizable,
                hints: Some(fixed),
                ..ordinary()
            });
            assert!(
                c.floating && c.fixed_auto && !c.excluded && !c.hold,
                "resizable={resizable:?} fixed hints: {c:?}"
            );
        }
    }

    #[test]
    fn accessory_and_prohibited_owners_excluded_despite_float_origin() {
        for policy in [ActivationPolicy::Accessory, ActivationPolicy::Prohibited] {
            for window_type in [WindowType::Normal, WindowType::Dialog] {
                let c = classify(&WindowFact {
                    activation_policy: Some(policy),
                    window_type: Some(window_type),
                    ..ordinary()
                });
                assert_excluded(&format!("{policy:?} {:?}", window_type.as_str()), &c);
            }
        }
    }

    #[test]
    fn elevated_standard_window_excluded_after_float_origins() {
        let standard = classify(&WindowFact {
            layer: Some(3),
            ..ordinary()
        });
        assert_excluded("elevated standard layer=3", &standard);

        // Recognized float origins at the same elevated layer still float.
        for window_type in [WindowType::Dialog, WindowType::Utility] {
            let c = classify(&WindowFact {
                layer: Some(3),
                window_type: Some(window_type),
                ..ordinary()
            });
            assert_floats(&format!("elevated {:?} layer=3", window_type.as_str()), &c);
        }
    }

    #[test]
    fn dialog_sheet_and_floating_roles_float_generically() {
        // Dialog / sheet / floating kinds float on the kind alone (no
        // transient/modal origin, no app identity on the fact).
        for window_type in [WindowType::Dialog, WindowType::Sheet, WindowType::Utility] {
            let c = classify(&WindowFact {
                window_type: Some(window_type),
                ..ordinary()
            });
            assert_floats(window_type.as_str(), &c);
            assert!(!c.fixed_auto, "{}: {c:?}", window_type.as_str());
        }
    }

    #[test]
    fn app_rule_exclude_dominates_overrides_preserving_flags() {
        // Explicit float, tile override, and sticky intent each lose
        // to a matched `Exclude`, alone and combined.
        for (label, explicit_float, tile_override, semantic_sticky) in [
            ("explicit-float", true, false, false),
            ("tile-override", false, true, false),
            ("semantic-sticky", false, false, true),
            ("all-overrides", true, true, true),
        ] {
            let c = classify_with(&ordinary(), Some(AppRuleAction::Exclude), |input| {
                input.explicit_float = explicit_float;
                input.tile_override = tile_override;
                input.semantic_sticky = semantic_sticky;
            });
            assert_excluded(label, &c);
            assert!(!c.own_excluded, "{label}: {c:?}");
            assert!(!c.border_only, "{label}: {c:?}");
        }

        // Own-process and border signals ride through unchanged.
        let own = classify_with(
            &WindowFact {
                process_id: Some("test-own-pid".to_owned()),
                shell_surface: Some(true),
                ..ordinary()
            },
            Some(AppRuleAction::Exclude),
            |_| {},
        );
        assert_excluded("own shell-surface", &own);
        assert!(own.own_excluded, "{own:?}");
        assert!(own.border_only, "{own:?}");
    }

    #[test]
    fn app_rule_float_never_bypasses_refusal_or_hold_gates() {
        let float = Some(AppRuleAction::Float);

        // Safety refusal and the nonordinary-layer refusal precede
        // `Float`: neither floats nor carries the origin bit.
        let safety = classify_with(
            &WindowFact {
                privileged: Some(true),
                ..ordinary()
            },
            float,
            |_| {},
        );
        assert_excluded("privileged", &safety);

        let elevated = classify_with(
            &WindowFact {
                layer: Some(3),
                ..ordinary()
            },
            float,
            |_| {},
        );
        assert_excluded("elevated layer", &elevated);

        // Holds precede `Float`: unreadable hints and an unknown
        // transient predicate (no independent float origin) hold.
        let unknown_hints = classify_with(
            &WindowFact {
                hints: None,
                ..ordinary()
            },
            float,
            |_| {},
        );
        assert!(
            unknown_hints.hold && !unknown_hints.floating && !unknown_hints.app_rule_float,
            "{unknown_hints:?}"
        );

        let unknown_transient = classify_with(
            &WindowFact {
                transient: None,
                ..ordinary()
            },
            float,
            |_| {},
        );
        assert!(
            unknown_transient.hold
                && !unknown_transient.floating
                && !unknown_transient.app_rule_float,
            "{unknown_transient:?}"
        );
    }

    #[test]
    fn app_rule_float_origin_only_when_float_changes_the_outcome() {
        let float = Some(AppRuleAction::Float);
        let fixed_hints = WindowSizeHints {
            min_w: Some(40),
            min_h: Some(90),
            max_w: Some(40),
            max_h: Some(90),
        };

        // Changed outcome: newcomer and retained-tiled ordinary
        // windows float only because of the rule.
        for (label, retained_tiled) in [("newcomer", false), ("retained-tiled", true)] {
            let c = classify_with(&ordinary(), float, |input| {
                input.retained_tiled = retained_tiled;
            });
            assert_floats(label, &c);
            assert!(c.app_rule_float, "{label}: {c:?}");
            assert!(!c.fixed_auto && !c.fixed_suppress, "{label}: {c:?}");
        }

        // Retained fixed-size tile: the retained pin suppresses the
        // fixed origin, so `Float` still changes tile to float.
        let retained_fixed = classify_with(
            &WindowFact {
                hints: Some(fixed_hints),
                ..ordinary()
            },
            float,
            |input| input.retained_tiled = true,
        );
        assert_floats("retained fixed", &retained_fixed);
        assert!(retained_fixed.app_rule_float, "{retained_fixed:?}");
        assert!(
            !retained_fixed.fixed_auto && !retained_fixed.fixed_suppress,
            "{retained_fixed:?}"
        );

        // Unchanged float outcomes keep their provenance, bit clear.
        let explicit = classify_with(&ordinary(), float, |input| input.explicit_float = true);
        assert_floats("explicit float", &explicit);
        assert!(!explicit.app_rule_float, "{explicit:?}");

        let sticky = classify_with(&ordinary(), float, |input| input.semantic_sticky = true);
        assert_floats("semantic sticky", &sticky);
        assert!(sticky.sticky && !sticky.app_rule_float, "{sticky:?}");

        let dialog = classify_with(
            &WindowFact {
                window_type: Some(WindowType::Dialog),
                ..ordinary()
            },
            float,
            |_| {},
        );
        assert_floats("dialog", &dialog);
        assert!(!dialog.app_rule_float, "{dialog:?}");

        let newcomer_fixed = classify_with(
            &WindowFact {
                hints: Some(fixed_hints),
                ..ordinary()
            },
            float,
            |_| {},
        );
        assert_floats("newcomer fixed", &newcomer_fixed);
        assert!(
            newcomer_fixed.fixed_auto && !newcomer_fixed.app_rule_float,
            "{newcomer_fixed:?}"
        );

        let latched = classify_with(&ordinary(), float, |input| input.automatic_fixed = true);
        assert_floats("automatic-fixed latch", &latched);
        assert!(latched.fixed_auto && !latched.app_rule_float, "{latched:?}");

        // Explicit tile override still wins: `Float` changes nothing.
        let tiled = classify_with(&ordinary(), float, |input| input.tile_override = true);
        assert_tiles("tile override", &tiled);
    }
}
