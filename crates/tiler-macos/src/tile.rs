#![forbid(unsafe_code)]

//! Tile development entry point (`tile --user-start ...`).
//!
//! Two product modes share one controller:
//!
//! - Scoped (bounded): an explicit non-empty bundle allowlist. Ghostty (any
//!   case/variant) never validates and never actuates in scoped mode. The
//!   signed bundled helper admits under an explicit helper-bundle scope
//!   (fixture exception).
//! - Unscoped (user dogfood): every ordinary app on each display's current
//!   user Space, minus both own bundles and optional exact bundle-ID
//!   exclusions. Ghostty is an ordinary product candidate here. An
//!   unscoped run with `--seconds 0` is unbounded (runs until the owner
//!   exits or a stop is published to its run directory); scoped runs stay
//!   finite with a hard watchdog.
//!
//! An explicitly started tile session over everyday apps (e.g.
//! TextEdit/Calculator class): the main (AppKit) thread
//! owns topology snapshots and lifecycle discovery, one dedicated input
//! thread owns its tap guard, one per-app AX owner observes and
//! actuates under pre-effect fences, and one engine thread plans. No
//! additive core API: input resolves to the existing `Focus`/`Move`/
//! `Resize`/`ToggleFloat`/`ToggleOrientation` commands, effects ride the
//! existing scoped backend.
//!
//! The same main thread owns one active-border carrier
//! ([`crate::ffi::BorderCarrier`]) driven by [`crate::border_runtime`]:
//! each per-app AX owner publishes its focused-window facts from already-read
//! snapshots, and the main loop joins the frontmost PID's record with the
//! live session/scope/Space/revision verdict plus the system accent. The
//! controller updates the panel only on observed frame/target/style change
//! and hides on every false/unknown leg (including lock and Space drift);
//! no app activation or policy flip happens on this path, and the carrier
//! never joins tiling (own-bundle exclusion). Scoped runs decorate only
//! in-scope frontmost apps (unrelated windows never decorate); unscoped
//! runs decorate ordinary apps through the same product gate. Border
//! configuration is startup-only (`--active-border-*`/settings file).
//!
//! Safety contract: explicit `--user-start` plus a non-empty bundle
//! allowlist are mandatory. Ghostty (any case/variant), the own bundle,
//! protected terminals, and unknown (`None`) bundles never write - at
//! validation AND at the effect boundary. A directly spawned probe-target
//! helper carries no LaunchServices bundle entry and no launch date, so a
//! named scope cannot admit it; the signed bundled helper (stable helper
//! bundle ID with a LaunchServices entry plus launch date) is admittable
//! under an explicit helper-bundle scope. Stop
//! and process loss leave windows in place; nothing restores geometry.
//!
//! The main thread never blocks on workers: discovery launches async,
//! shutdown runs under one global deadline independent of blocked AX, and
//! a cancellable watchdog enforces the hard lifetime (soft deadline plus
//! bounded teardown plus finite grace) with a dirty forced exit rather than
//! a hang. The main thread performs no AX reads (workspace-frontmost only):
//! the AX focused leg is read boundedly on each owning per-app AX thread
//! and stamped at send time, so a hung app can never stall the controller.
//! The process may exit unclean with diagnostics rather than hang.

#[cfg(target_os = "macos")]
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::active_border::ActiveBorderOptions;
use crate::config::{MAX_PROBE_SECONDS, ProbeModifier};
use crate::dev_selection::{TileScope, launchable as selection_launchable};
use crate::input_policy::InputPreset;
use crate::scope::AppScope;

/// Default tile lifetime (seconds): finite and well under the probe max.
pub const DEFAULT_TILE_SECONDS: u64 = 30;
/// Tile lifetime bound (seconds): the configured probe max.
pub const MAX_TILE_SECONDS: u64 = MAX_PROBE_SECONDS;

/// Which input route the tile run arms. The event tap is the sole product
/// route with exact-chord pair suppression; off parks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TileInput {
    /// Continuous event tap with exact-chord pair suppression (default).
    #[default]
    Tap,
    /// No interception: open-loop on AX observations.
    Off,
}

impl TileInput {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "tap" => Ok(Self::Tap),
            "off" => Ok(Self::Off),
            other => Err(format!("unknown --input '{other}' (expected tap|off)")),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tap => "tap",
            Self::Off => "off",
        }
    }
}

/// Foreground log verbosity for a tile run: the structured stderr log lines
/// are the existing runtime events (static tokens plus counters only, never
/// user content). Normal emits lifecycle/recovery lines only; verbose adds
/// a periodic counter heartbeat; trace shortens the heartbeat cadence and
/// adds input forward/ignore counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TileLogLevel {
    /// Lifecycle and recovery lines only (default).
    #[default]
    Normal,
    /// Plus a periodic counter heartbeat (~10 s).
    Verbose,
    /// Faster heartbeat (~2 s) plus input forward/ignore counters.
    Trace,
}

impl TileLogLevel {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "normal" => Ok(Self::Normal),
            "verbose" => Ok(Self::Verbose),
            "trace" => Ok(Self::Trace),
            other => Err(format!(
                "unknown --log '{other}' (expected normal|verbose|trace)"
            )),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Verbose => "verbose",
            Self::Trace => "trace",
        }
    }
}

/// Validated tile request: explicit user start plus a product selection
/// (scoped non-empty allowlist, or unscoped ordinary apps) plus a lifetime.
/// Construction never touches the OS. Unscoped `--seconds 0` means
/// unbounded (owner exit or exact-PID stop ends the run); scoped runs are
/// always bounded.
#[derive(Debug, Clone, PartialEq)]
pub struct TileRequest {
    pub user_start: bool,
    pub scopes: Vec<String>,
    pub seconds: u64,
    pub input: TileInput,
    pub modifier: ProbeModifier,
    pub preset: InputPreset,
    /// Unscoped product mode (ordinary apps minus own bundles/exclusions).
    /// Without it the run is scoped (explicit allowlist, Ghostty refused).
    pub unscoped: bool,
    /// Diagnostic-only stay injection (`--diag-stay-index 1|2`): exactly one
    /// numbered stay chord (Desktop 1 or 2) appended to the effective tap
    /// table, so the normal tap/admit/drain path proves the armed stay.
    /// Gated in [`TileRequest::validate`]: explicit `--user-start` plus
    /// `--input tap` plus exactly `--scope com.apple.TextEdit` (never
    /// unscoped), finite scoped lifetime, and a duplicate-free effective
    /// chord. No product/default binding changes.
    pub diag_stay: Option<u8>,
    /// Diagnostic-only trailing-slot click injection
    /// (`--diag-trailing-click`): once per run, copy the ACTUAL rendered
    /// trailing binding off the live AppKit targets (never reconstructed,
    /// never a direct select-0 substitute) and loop it back through the
    /// same click channel an AppKit press would use, so the normal
    /// kind-routed drain plus engine admission plus fresh fences prove
    /// the trailing select-or-create. Gated in [`TileRequest::validate`]:
    /// explicit `--user-start` plus `--input tap` plus exactly
    /// `--scope com.apple.TextEdit` (never unscoped) plus finite scoped
    /// lifetime. No product/default binding changes.
    pub diag_trailing_click: bool,
    /// Exact bundle-ID exclusions (unscoped only).
    pub excluded: Vec<String>,
    /// Foreground log verbosity.
    pub log: TileLogLevel,
    /// Exact-run directory for graceful lifecycle (created by the
    /// foreground launcher and passed here): the owner polls
    /// `<dir>/stop-requested` every cadence and publishes its terminal
    /// outcome JSON to `<dir>/outcome.json`. `None` keeps the plain
    /// bounded behavior with stdout as the only outcome channel.
    pub run_dir: Option<String>,
    /// Development-only fixture-owned Space SIDs (repeatable
    /// `--fixture-owned-space SID`): the exact native SIDs the leg
    /// controller created for this run. Empty disables the gate (normal
    /// product unchanged); non-empty arms the adapter actuator gates.
    /// Opaque native set: membership only, no policy. Validated in
    /// [`TileRequest::validate`] (exact fixture scope, never unscoped,
    /// explicit harness run directory).
    pub fixture_owned_spaces: Vec<u64>,
    /// Development-only recorded initial starting current
    /// (`--fixture-starting-space SID`): the stay-return source the
    /// controller recorded. `None` disables with the set above.
    pub fixture_starting_space: Option<u64>,
    /// Startup border configuration (master switch plus ring style).
    /// Startup-only: a running session never re-reads it.
    pub border: ActiveBorderOptions,
    /// Startup pager-highlight configuration (focused-miniature fallback
    /// colour plus theme source). Startup-only: a running session never
    /// re-reads it; the live accent itself resolves per paint, never a
    /// frozen boot snapshot. Independent from the ring.
    pub pager_highlight: crate::pager_highlight::PagerHighlightStyle,
    /// Startup drag-preview configuration (master switch plus fill).
    /// Startup-only: a running session never re-reads it.
    pub drag: crate::drag_drop::DragOptions,
    /// Startup workspace-indicator configuration (display mode plus
    /// representative icons). Startup-only: a running session never
    /// re-reads it.
    pub indicator: crate::workspace_indicator::IndicatorOptions,
    /// Raw core-owned settings acquired at startup (CLI-over-file; see
    /// `dev_selection::collect_raw_core_settings`). Forwarded verbatim as
    /// the initial revisioned settings exchange; core owns
    /// validation/defaulting with per-field diagnostics.
    pub core_settings: Vec<(String, tiler_core::connection::RawSettingValue)>,
}

impl TileRequest {
    pub fn validate(&self) -> Result<(), String> {
        if !self.user_start {
            return Err("tile requires explicit --user-start".to_owned());
        }
        if self.unscoped {
            if !self.scopes.is_empty() {
                return Err(
                    "tile: --scope and --unscoped are mutually exclusive (drop --unscoped for the allowlist mode)"
                        .to_owned(),
                );
            }
            if self.seconds > MAX_TILE_SECONDS {
                return Err(format!(
                    "seconds must be 0..={MAX_TILE_SECONDS} (0 = unbounded), got {}",
                    self.seconds
                ));
            }
        } else {
            if self.scopes.is_empty() {
                return Err("tile requires at least one --scope BUNDLE".to_owned());
            }
            if self.seconds == 0 || self.seconds > MAX_TILE_SECONDS {
                return Err(format!(
                    "seconds must be 1..={MAX_TILE_SECONDS}, got {}",
                    self.seconds
                ));
            }
            if !self.excluded.is_empty() {
                return Err("tile: --exclude needs --unscoped".to_owned());
            }
        }
        if let Some(dir) = &self.run_dir
            && dir.is_empty()
        {
            return Err("tile: --run-dir must not be empty".to_owned());
        }
        // Development-only fixture gate (adapter boundary, default
        // disabled): only accepted with the exact fixture scope, never
        // unscoped, and only with an explicit harness run directory. An
        // absent/empty set leaves the normal product unchanged; an unsafe
        // test configuration refuses here before any effect.
        crate::fixture_gate::validate_fixture_gate(
            &self.scopes,
            self.unscoped,
            &self.run_dir,
            &self.fixture_owned_spaces,
            self.fixture_starting_space,
        )?;
        self.selection().validate()?;
        if let Some(index) = self.diag_stay {
            // Diagnostic-only stay injection: exactly one numbered stay
            // (Desktop 1 or 2) over the normal tap/admit/drain path. Narrow
            // gates: the tap route, a scoped TextEdit-only run (never
            // unscoped, so no ordinary-app input authority), and the finite
            // scoped lifetime above. The chord is the fixed Shift+Alt+digit
            // shape, refused here when it is not duplicate-free in the run's
            // own effective catalogue under its own preset/modifier.
            if index != 1 && index != 2 {
                return Err("tile: --diag-stay-index must be 1 or 2".to_owned());
            }
            if self.input != TileInput::Tap {
                return Err("tile: --diag-stay-index needs --input tap".to_owned());
            }
            if self.unscoped {
                return Err(
                    "tile: --diag-stay-index refuses --unscoped (TextEdit-only scope)".to_owned(),
                );
            }
            // TextEdit-only scope, spelled literally so this product file
            // never names the diagnostic route module (the isolation test
            // pins that): must equal the disposable-post bundle constant.
            if self.scopes != ["com.apple.TextEdit"] {
                return Err(
                    "tile: --diag-stay-index needs exactly --scope com.apple.TextEdit".to_owned(),
                );
            }
            let binding =
                diag_stay_binding(index).ok_or("tile: --diag-stay-index has no digit leg")?;
            let catalogue = crate::input_policy::effective_bindings(
                self.preset,
                self.modifier,
                &product_catalogue(),
            );
            let want = crate::workspace_input::effective_flags_for(self.modifier, &binding);
            if catalogue.iter().any(|existing| {
                existing.key_code == binding.key_code
                    && crate::workspace_input::effective_flags_for(self.modifier, existing) == want
            }) {
                return Err(
                    "tile: --diag-stay-index chord collides with the effective catalogue"
                        .to_owned(),
                );
            }
        }
        if self.diag_trailing_click {
            // Diagnostic-only trailing-click injection: the same narrow
            // gates as the stay injection (tap route, scoped
            // TextEdit-only run, finite scoped lifetime above) minus the
            // chord-collision leg (no tap chord is involved: the drain
            // consumes the actual rendered trailing binding through its
            // own kind/generation/revision fences).
            if self.input != TileInput::Tap {
                return Err("tile: --diag-trailing-click needs --input tap".to_owned());
            }
            if self.unscoped {
                return Err(
                    "tile: --diag-trailing-click refuses --unscoped (TextEdit-only scope)"
                        .to_owned(),
                );
            }
            // TextEdit-only scope, spelled literally so this product file
            // never names the diagnostic route module (the isolation test
            // pins that): must equal the disposable-post bundle constant.
            if self.scopes != ["com.apple.TextEdit"] {
                return Err(
                    "tile: --diag-trailing-click needs exactly --scope com.apple.TextEdit"
                        .to_owned(),
                );
            }
        }
        // Defensive: a preset must never arm an empty chord set (Compatible
        // only removes known-conflicting arrows/digits, so this is
        // unreachable today, but an empty tap would silently intercept
        // nothing).
        if crate::input_policy::effective_bindings(self.preset, self.modifier, &product_catalogue())
            .is_empty()
        {
            return Err("preset disables every chord; refusing an empty tap".to_owned());
        }
        Ok(())
    }

    #[must_use]
    pub fn selection(&self) -> TileScope {
        if self.unscoped {
            TileScope::Unscoped {
                excluded: self.excluded.clone(),
            }
        } else {
            TileScope::Scoped(self.scope())
        }
    }

    /// True for an unbounded product run (unscoped `--seconds 0`): no
    /// deadline and no hard watchdog; owner exit or exact-PID stop ends it.
    #[must_use]
    pub const fn is_unbounded(&self) -> bool {
        self.unscoped && self.seconds == 0
    }

    #[must_use]
    pub fn scope(&self) -> AppScope {
        AppScope {
            allowed: self.scopes.clone(),
        }
    }
}

/// Product chord catalogue: the basic tiling chords plus the armed
/// select subset (19 rows: numbered existing-Space `1..9`, the trailing
/// select-0, the 8 relative
/// selects, the previous toggle) plus the armed numbered send-follow
/// subset (10 rows: `workspace-send-0..9` as `Ctrl+Shift+digit` under the
/// default Ctrl role). Stays, relative sends, outputs, and the trailing
/// stay-0 never enter the tap table (the engine refuses them as
/// the backstop even if configured); the diagnostic `--diag-stay-index`
/// route appends exactly one stay chord explicitly (see
/// [`diag_stay_binding`]), never by default.
#[must_use]
pub fn product_catalogue() -> Vec<crate::runtime_types::TileBinding> {
    let mut catalogue = crate::native_input::tile_catalogue();
    catalogue.extend(crate::workspace_select::bindings());
    catalogue.extend(crate::workspace_send::bindings());
    catalogue
}

/// Diagnostic-only stay binding for the `--diag-stay-index` harness: the
/// Desktop-N digit keycode with the Shift+Alt arms carrying the stay
/// (`follow: false`) action for Desktop 1 or 2. The Shift+Alt+digit shape
/// is duplicate-free in the effective product catalogue (digits only carry
/// the plain select and Shifted send shapes), so the tap consumes it
/// exactly like a product chord and the engine admits it through the normal
/// tap/admit/drain/owner/settle path. `None` for any other index. Pure;
/// unit-tested.
#[must_use]
pub fn diag_stay_binding(index: u8) -> Option<crate::runtime_types::TileBinding> {
    if index != 1 && index != 2 {
        return None;
    }
    crate::desktop_shortcuts::desktop_digit_keycode(u32::from(index)).map(|key_code| {
        crate::runtime_types::TileBinding {
            key_code,
            shift: true,
            alt: true,
            aux: false,
            action: crate::runtime_types::InputSemanticAction::WorkspaceSend {
                index,
                follow: false,
            },
        }
    })
}

/// Whether a discovered (pid, bundle) may be launched under a scoped
/// allowlist: exact membership at the effect gate (Ghostty, own bundle,
/// protected terminals, and unknown bundles never pass), never the process
/// itself. Unscoped discovery uses
/// [`crate::dev_selection::launchable`] instead (same PID/bundle hygiene,
/// ordinary apps including Ghostty admitted).
#[must_use]
pub fn launchable(scope: &AppScope, pid: u32, bundle: &str) -> bool {
    selection_launchable(&TileScope::Scoped(scope.clone()), pid, bundle)
}

/// Terminal JSON outcome: honest counters and outcome vs live evidence.
/// Geometry is never restored (stop leaves windows in place); a refused or
/// dirty run reports so, never a bare claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileOutcome {
    pub outcome: String,
    pub seconds: u64,
    /// Product mode: `scoped` (explicit allowlist, Ghostty refused) or
    /// `unscoped` (ordinary apps, Ghostty an ordinary candidate).
    pub mode: String,
    /// True for an unbounded product run (no deadline, no hard watchdog).
    pub unbounded: bool,
    pub input: TileInput,
    pub modifier: String,
    pub preset: String,
    /// Armed chord count under the selected preset (Compatible < catalogue).
    pub active_chords: usize,
    pub scopes: Vec<String>,
    /// Exact bundle-ID exclusions (unscoped only).
    pub excluded: Vec<String>,
    pub launched: u64,
    pub launch_refused: u64,
    pub terminated: u64,
    pub workers_ready: u64,
    pub workers_failed: u64,
    /// Actual per-worker backend identity-binding refusals recorded inside
    /// the factory (bounded reason tokens; repeated generations of the
    /// same PID count separately). Taken as one settled snapshot after the
    /// bounded runtime shutdown; unrelated spawn refusals stay in
    /// `launch_refused`.
    pub identity_refusals: Vec<crate::native_tile_backend::IdentityRefusalCount>,
    /// True when the tally is complete for the run: no runtime started (no
    /// worker could have attempted a binding), or the bounded shutdown
    /// ended clean with nothing retained. False marks the snapshot as a
    /// lower bound only (unclean shutdown; retained workers may still
    /// refuse later).
    pub identity_refusals_complete: bool,
    pub topology_updates: u64,
    pub topology_failures: u64,
    pub display_events: u64,
    pub lock_stops: u64,
    pub secure_active_seen: u64,
    pub gated_ms: u64,
    pub input_refusal: Option<String>,
    /// Latest continuous-tap counters (`None` for the off route): timeout
    /// re-enables, user-input notifications, and enabled-readback-only
    /// recoveries are first-class terminal evidence (cumulative across
    /// fresh-guard recreations).
    pub tap_report: Option<crate::ffi::TapSourceReport>,
    /// Drag-preview arm terminal state (`None` = the arm ran; `Some` =
    /// parked with its reason: disabled switch, off route, spawn denial,
    /// or tap-thread refusal).
    pub drag_parked: Option<String>,
    /// Latest mouse-tap counters for the drag arm (`None` when parked).
    pub drag_report: Option<crate::ffi::TapSourceReport>,
    /// Engine preview queries resolved on the drag arm.
    pub drag_previews: u64,
    /// Engine drop submits accepted on the drag arm.
    pub drag_drops: u64,
    /// Drag gestures cancelled dead (Escape, stale fence, failed submit).
    pub drag_cancels: u64,
    pub shutdown_outcome: String,
    pub shutdown_joined: usize,
    pub shutdown_retained: usize,
    /// True only when the run reached a verified terminal state with a
    /// clean bounded shutdown (no refusal, no retained workers). The
    /// foreground launcher parses this alongside `outcome`: stderr log
    /// lines never decide success.
    pub shutdown_clean: bool,
    pub input_forwarded: u64,
    pub input_ignored: u64,
    /// Matched tap edges that entered the pipeline (tap report `matched`;
    /// 0 when no tap route ran). Edge counts partition into the buckets
    /// below; `input_forwarded` is a processed-action count and is not the
    /// edge dispatch bucket.
    pub input_matched: u64,
    /// Matched edges accepted by the engine control lane (edge count).
    pub input_dispatched: u64,
    /// Consumed exact-chord KeyDowns refused owner-side (edge count).
    pub input_consumed_refused: u64,
    /// Consumed-refused edge count split by exact fixed reason, in reason
    /// order (zero rows omitted). Empty when no tap route ran or the run
    /// refused before owner triage; the aggregate above is the saturating
    /// sum of these rows from one settled snapshot.
    pub input_consumed_refused_by_reason: Vec<crate::native_input::ConsumedRefusalCount>,
    /// Matched edges lost when the bounded tap callback channel was full
    /// (or already closed at teardown).
    pub input_tap_dropped: u64,
    /// Matched edges still queued when a guard retired or the source stopped
    /// (never triaged).
    pub input_tap_unhandled: u64,
    /// Matched edges drained at shutdown whose action could not enter the
    /// already-closed control lane.
    pub input_dispatch_closed: u64,
    /// True when `input_matched` equals the sum of the six terminal edge
    /// buckets (or no tap route ran). False is honest unaccounted input.
    pub input_reconciled: bool,
    pub input_refused_no_focus: u64,
    /// Armed select-only actions handed to the main-thread drain.
    pub input_select_enqueued: u64,
    /// Armed select-only actions refused before enqueue (no topology yet,
    /// or a select already claimed/pending).
    pub input_select_refused: u64,
    /// Indicator segment/menu rebuilds applied to the native status item
    /// (change-only; 0 when the indicator is off or hidden).
    pub indicator_updates: u64,
    /// Indicator segment clicks submitted through the guarded engine lane
    /// (accepted submissions; refusals log with static reasons).
    pub indicator_clicks: u64,
    pub observations_published: u64,
    pub observation_failures: u64,
    /// Pushed border carrier effects (main-thread controller): creates,
    /// move/restyle updates, hides, and carrier-call failures.
    pub border_shows: u64,
    pub border_updates: u64,
    pub border_hides: u64,
    pub border_errors: u64,
    /// Maximum observed-frame→panel-application lag in milliseconds,
    /// sampled on pushed border shows/updates only (0 when none pushed).
    pub border_apply_lag_max_ms: u64,
    /// Pushed border show/update count backing the maximum above.
    pub border_apply_samples: u64,
    pub note: String,
}

impl TileOutcome {
    #[cfg(any(target_os = "macos", test))]
    fn refused(request: &TileRequest, reason: String) -> Self {
        Self {
            outcome: "refused".to_owned(),
            seconds: request.seconds,
            mode: mode_str(request.unscoped).to_owned(),
            unbounded: request.is_unbounded(),
            input: request.input,
            modifier: request.modifier.as_str().to_owned(),
            preset: request.preset.as_str().to_owned(),
            active_chords: 0,
            scopes: request.scopes.clone(),
            excluded: request.excluded.clone(),
            launched: 0,
            launch_refused: 0,
            terminated: 0,
            workers_ready: 0,
            workers_failed: 0,
            // No runtime started, so no per-worker binding was attempted:
            // the empty tally is complete for this refused run.
            identity_refusals: Vec::new(),
            identity_refusals_complete: true,
            topology_updates: 0,
            topology_failures: 0,
            display_events: 0,
            lock_stops: 0,
            secure_active_seen: 0,
            gated_ms: 0,
            input_refusal: Some(reason),
            tap_report: None,
            drag_parked: Some("not-started".to_owned()),
            drag_report: None,
            drag_previews: 0,
            drag_drops: 0,
            drag_cancels: 0,
            shutdown_outcome: "not-started".to_owned(),
            shutdown_joined: 0,
            shutdown_retained: 0,
            shutdown_clean: false,
            input_forwarded: 0,
            input_ignored: 0,
            input_matched: 0,
            input_dispatched: 0,
            input_consumed_refused: 0,
            input_consumed_refused_by_reason: Vec::new(),
            input_tap_dropped: 0,
            input_tap_unhandled: 0,
            input_dispatch_closed: 0,
            input_reconciled: true,
            input_refused_no_focus: 0,
            input_select_enqueued: 0,
            input_select_refused: 0,
            indicator_updates: 0,
            indicator_clicks: 0,
            observations_published: 0,
            observation_failures: 0,
            border_shows: 0,
            border_updates: 0,
            border_hides: 0,
            border_errors: 0,
            border_apply_lag_max_ms: 0,
            border_apply_samples: 0,
            note: "no effects ran; no restoration performed".to_owned(),
        }
    }
}

/// Heartbeat interval: verbose every 10 s, trace every 2 s. `None`
/// disables the heartbeat (normal). Time-based (not a body stride):
/// bodies no longer run at a fixed cadence.
#[must_use]
pub const fn heartbeat_interval(log: TileLogLevel) -> Option<std::time::Duration> {
    match log {
        TileLogLevel::Normal => None,
        TileLogLevel::Verbose => Some(std::time::Duration::from_secs(10)),
        TileLogLevel::Trace => Some(std::time::Duration::from_secs(2)),
    }
}

/// Change-only heartbeat snapshot: the counters one heartbeat line prints.
/// The main loop prints a heartbeat at most every stride AND only when this
/// snapshot differs from the last printed one, so an idle run goes quiet
/// instead of reprinting identical counters forever (bounded-diagnostic
/// parity: empty windows emit nothing). `input` carries the
/// forward/ignore pair on trace, `None` on verbose (which prints neither).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeartbeatState {
    pub launched: u64,
    pub terminated: u64,
    pub topo_updates: u64,
    pub topo_failures: u64,
    pub lock_stops: u64,
    pub secure_seen: u64,
    pub input: Option<(u64, u64)>,
}

/// Trailing-cleanup gate after the cooperative select drain: only a clean
/// drained/reaped selector (`select_unclean` none) may run MC removal
/// effects. An unclean drain means the owner is still live - e.g. a hung
/// MC-create owner that may still actuate - so every owned SID is retained
/// as explicit residue and ALL cleanup effects are skipped; the hung owner
/// can never overlap the main-thread remover. Returns the retained-residue
/// lines on the unclean arm (one per owned SID), or `None` on the clean arm
/// (the caller runs the preexisting cleanup loop). Pure and portable so
/// the decision path itself is unit-tested with real lifecycle ownership.
#[cfg(any(target_os = "macos", test))]
fn trailing_cleanup_decision(select_unclean: Option<&str>, owned: &[u64]) -> Option<Vec<String>> {
    select_unclean.map(|_| {
        owned
            .iter()
            .map(|sid| {
                format!(
                    "tiler-macos dev trailing residue sid={sid} reason=select drain unclean; retained without removal complete=true"
                )
            })
            .collect()
    })
}

/// Product-mode token for terminal JSON (`scoped` vs `unscoped`).
#[must_use]
pub const fn mode_str(unscoped: bool) -> &'static str {
    if unscoped { "unscoped" } else { "scoped" }
}

/// Best-effort terminal outcome persistence for exact-run lifecycle:
/// writes the terminal JSON body to `<run_dir>/outcome.json` when a run
/// directory was passed. Std-only, never fails the run (stdout stays the
/// primary outcome channel; a missing/unwritable directory simply skips).
/// The write is atomic (temporary file plus rename) so an observer that
/// sees the path always reads the complete body.
pub fn write_run_outcome(run_dir: &Option<String>, body: &str) {
    let Some(dir) = run_dir else { return };
    if dir.is_empty() {
        return;
    }
    let dir = std::path::Path::new(dir);
    let tmp = dir.join(".outcome.json.tmp");
    if std::fs::write(&tmp, body).is_err() {
        return;
    }
    let _ = std::fs::rename(&tmp, dir.join("outcome.json"));
}

/// Portable entry: validates, then runs the native controller (macOS-only).
/// Exit codes: 2 usage/validation, 1 runtime refusal or failure.
/// Terminal JSON bodies (both success and refusal) persist to the run
/// directory's `outcome.json` when `--run-dir` was passed, so an exact-run
/// launcher observes completion without process attribution.
pub fn run_tile(request: TileRequest) -> Result<String, (i32, String)> {
    crate::world_dispatch::legacy_core_trace_enabled();
    request.validate().map_err(|reason| (2, reason))?;
    let run_dir = request.run_dir.clone();
    #[cfg(target_os = "macos")]
    {
        // The presentation trace is armed for exactly the native run and
        // only when the foreground log level is `trace`; every entry point
        // checks this process flag before any identity or native work.
        let result = {
            let _trace_scope =
                crate::mc_presentation_trace::scope(request.log == TileLogLevel::Trace);
            native::run(request)
        };
        match &result {
            Ok(body) => write_run_outcome(&run_dir, body),
            Err((_, body)) => write_run_outcome(&run_dir, body),
        }
        result
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = request;
        let _ = run_dir;
        Err((1, "tile is macOS-only".to_owned()))
    }
}

/// Drain queued toggle bindings against one render generation: the pure,
/// AppKit-free half of [`native::IndicatorGuard::drain_toggles`]. Each
/// queued click resolves through
/// [`crate::workspace_indicator::toggle_click_action`]; an accepted
/// submission counts exactly once (the caller supplies the guarded-lane
/// submit as `submit`), and a generation-drifted one is discarded with the
/// bounded static-token reason. Returns `(accepted, discarded)` so callers
/// and tests observe the same verdicts the counters and logs report.
#[cfg(any(target_os = "macos", test))]
fn drain_toggle_clicks(
    driver: &mut crate::workspace_indicator::IndicatorDriver,
    rx: &std::sync::mpsc::Receiver<crate::workspace_indicator::IndicatorToggleClick>,
    current_generation: u64,
    submit: &mut dyn FnMut(crate::runtime_types::InputSemanticAction) -> bool,
) -> (u64, u64) {
    let mut accepted = 0;
    let mut discarded = 0;
    while let Ok(click) = rx.try_recv() {
        match crate::workspace_indicator::toggle_click_action(
            click.ui_generation,
            current_generation,
        ) {
            Ok(action) => {
                let submitted = submit(action);
                if submitted {
                    driver.toggle_submitted();
                    accepted += 1;
                }
                eprintln!("tiler-macos dev indicator toggle submitted={submitted}");
            }
            Err(reason) => {
                discarded += 1;
                eprintln!(
                    "tiler-macos dev indicator toggle discarded reason={}",
                    crate::workspace_indicator::bound_click_discard_reason(&reason),
                );
            }
        }
    }
    (accepted, discarded)
}

/// Typed current user Spaces for one readable snapshot, or `None` when
/// the topology is not provably readable. Every display must home to a
/// row with a current Space (raw rows are not enough: empty rows and a
/// missing current are unreadable, never a known-empty set), and every
/// current must be a proven user or fullscreen Space. All-fullscreen
/// currents yield a known-empty user set (legitimate); any typed homing
/// failure or non-user/fullscreen current leaves the topology unknown
/// rather than overruling the failure with a partial publication.
#[cfg(any(target_os = "macos", test))]
fn snapshot_user_context(
    snapshot: &crate::topology::TopologySnapshot,
    space_type: &dyn Fn(u64) -> Option<crate::ffi::SlsSpaceType>,
) -> Option<Vec<u64>> {
    use crate::ffi::SlsSpaceType;
    if snapshot.displays.is_empty() {
        return None;
    }
    let mut users = Vec::new();
    for display in &snapshot.displays {
        let (_, current) = crate::topology::homed_spaces(snapshot, display.cg_id)?;
        let sid = current?;
        match space_type(sid) {
            Some(SlsSpaceType::User) => users.push(sid),
            Some(SlsSpaceType::Fullscreen) => {}
            _ => return None,
        }
    }
    Some(users)
}

/// Publish typed current user Spaces from the snapshot already taken on
/// this thread. Passive effects use only user currents; a known-empty
/// set is still a readable topology (armed input admits there). An
/// unreadable/malformed topology invalidates the context instead:
/// admission denies until the next good snapshot republishes, and no
/// current is guessed.
#[cfg(any(target_os = "macos", test))]
fn refresh_snapshot_context(
    poll: &mut crate::topology::TopologyPoll,
    store: &crate::input_eligibility::TopologyContextStore,
    snapshot: &crate::topology::TopologySnapshot,
    space_type: &dyn Fn(u64) -> Option<crate::ffi::SlsSpaceType>,
) -> bool {
    let changed = !matches!(poll.poll(snapshot), crate::topology::PollOutcome::Unchanged);
    // Space-type reads can recover without changing the snapshot hash.
    if changed || !store.known() {
        match snapshot_user_context(snapshot, space_type) {
            Some(users) => store.publish_context(users, snapshot.revision),
            None => store.invalidate_context(),
        }
    }
    changed
}

#[cfg(target_os = "macos")]
pub(crate) use native::IndicatorGuard;
#[cfg(all(target_os = "macos", test))]
pub(crate) use native::{assemble_segment_rows, render_groups};

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use crate::host_recovery_grid::{HOST_EVENT_FALLBACK, HostRecoveryGrid};
    use crate::input_policy::effective_bindings;
    use crate::native_input::{OffTileFactory, TapTileFactory, interception_gate};
    use crate::native_tile_backend::{IdentityRefusalTally, ScopedAxFactory};
    use crate::runtime::{
        FocusEvidence, IntentStoreMode, Runtime, RuntimeConfig, TopologyMode, WorkerReadiness,
    };
    use crate::runtime_backend::InputSourceFactory;
    use crate::topology::{TopologyPoll, TopologySnapshot, build_snapshot};

    // Conditional recovery (1 s grid tick) + discovery (5 s max-delay on
    // the same grid): see `RecoveryCadence`/`DiscoverySchedule` below and
    // the reasons on `RecoveryReasons`. Signed defaults enable both
    // presentation consumers, so the default product keeps recovery
    // armed; it disarms only with both off and no other reason holding.
    /// Gate-held backstop: a held iteration parks event-driven on the
    /// wake (session/foreground notifications return it immediately via
    /// the mark-before-signal generation protocol) and rechecks at most
    /// this late, covering a missed notification or a lagging session
    /// dictionary.
    const HELD_BACKSTOP: Duration = Duration::from_secs(1);
    /// Discovery backstop: pending launch/terminate notifications run a
    /// pass on the event; this bounds a missed notification at 5 s.
    const DISCOVERY_BACKSTOP: Duration = Duration::from_secs(5);
    /// Bounded discovery retry spacing (a refused launch grant retries
    /// quickly, a bounded number of times, then waits for the backstop).
    const DISCOVERY_RETRY_INTERVAL: Duration = Duration::from_millis(250);
    /// Maximum refused-launch retries per discovery pass chain.
    const DISCOVERY_MAX_RETRIES: u32 = 4;
    /// Display-refresh recheck: one bounded second delivery for displays
    /// still joining at the AppKit trailing edge (the former 250 ms
    /// cadence role inside [`DisplayRefresh`]).
    const DISPLAY_RECHECK: Duration = Duration::from_millis(250);
    /// Bounded shutdown independent of blocked AX (joins proven exits only;
    /// the rest retain for reap instead of hanging the exit).
    const SHUTDOWN_BOUND: Duration = Duration::from_secs(5);
    /// Finite grace past the soft deadline plus bounded teardown before the
    /// watchdog forces the exit. The main loop is soft (a stalled main
    /// thread would otherwise overrun the tile lifetime silently); the
    /// watchdog is the hard lifetime.
    const WATCHDOG_GRACE: Duration = Duration::from_secs(30);
    /// Modest grace past the bounded shutdown for the stop-file deadline
    /// watcher on unbounded runs: after a stop is observed the controller
    /// gets `SHUTDOWN_BOUND` plus this grace, then a dirty forced exit if
    /// wedged. No finite lifetime on a normal (unstopped) dogfood run.
    const STOP_WATCHDOG_GRACE: Duration = Duration::from_secs(10);

    /// Pure watchdog limit: finite startup plus soft run lifetime plus
    /// bounded teardown plus finite grace. Unit-tested; the live watchdog
    /// below sleeps to exactly this.
    fn watchdog_limit(
        startup: Duration,
        seconds: u64,
        teardown: Duration,
        grace: Duration,
    ) -> Duration {
        startup + Duration::from_secs(seconds) + teardown + grace
    }

    /// Pure stop-file deadline: bounded teardown plus modest grace. The
    /// live stop watcher below sleeps to exactly this; unit-tested, never
    /// effectful.
    fn stop_limit(teardown: Duration, grace: Duration) -> Duration {
        teardown + grace
    }

    use crate::watchdog::Watchdog;

    struct TrackedApp {
        launch_date: Option<String>,
        /// The one bounded replacement for a settled pre-Ready startup
        /// failure of this tracked identity has been spent. Any fresh
        /// tracking (launch-date drift, or reappearing after leaving
        /// the tracked set) resets it with the new entry.
        startup_retry_used: bool,
    }

    /// One live topology snapshot plus the raw main-thread display rows
    /// (for the raw `visibleFrame` diagnostic at publication). Reads only;
    /// a failed read fails closed (the stale context fences plans).
    fn snapshot_live() -> Result<(TopologySnapshot, Vec<crate::ffi::NsDisplay>), String> {
        let ns = crate::ffi::ns_display_snapshot().map_err(|e| format!("display snapshot: {e}"))?;
        let rows = crate::ffi::sls_display_rows().map_err(|e| format!("space rows: {e}"))?;
        let separate = crate::ffi::ns_separate_spaces();
        let snapshot = build_snapshot(&ns, &rows, separate);
        Ok((snapshot, ns))
    }

    /// Raw AppKit `visibleFrame` floats, one stderr line per display,
    /// emitted only when topology is published. `{}` is `Display` formatting:
    /// fractional edges print unquantized.
    fn log_topology_visible_frames(ns: &[crate::ffi::NsDisplay]) {
        for d in ns {
            eprintln!(
                "tiler-macos topology visibleFrame cg_id={} scale={} x={} y={} w={} h={}",
                d.cg_id, d.scale, d.visible.x, d.visible.y, d.visible.w, d.visible.h,
            );
        }
    }

    fn warn_select_scope(separate: Option<bool>) {
        match separate {
            Some(true) => {}
            Some(false) => eprintln!(
                "tiler-macos: Displays have separate Spaces is off; per-display and fullscreen Space switching are unavailable"
            ),
            None => eprintln!(
                "tiler-macos: could not read Displays have separate Spaces; per-display and fullscreen Space switching are unavailable"
            ),
        }
    }

    /// Idle wait for gate-held iterations (locked/unknown session,
    /// loginwindow foreground, unreadable foreground): park in the host
    /// runloop until a publisher signals past the top-of-loop `seen` or
    /// the held backstop elapses, then recheck the gate. `seen` is carried
    /// from the loop top (before the sticky takes): a publisher landing
    /// between the takes and this park advances past `seen`, so the park
    /// returns immediately instead of swallowing a known signal until the
    /// backstop — a session notification marks sticky state before
    /// signalling, so it returns here at once. Never resnapshots here.
    fn park_held(
        wake: &crate::ffi::MainRunloopWake,
        seen: u64,
        select_main: &crate::select_main_request::SelectMainRequestChannel,
    ) {
        select_main.pause();
        wake.park_until(seen, Instant::now() + HELD_BACKSTOP);
        // A woken loop already checks the host gates before dispatching
        // each ticket, even if the cadence body parks idle again.
        select_main.resume();
    }

    /// Event-driven shutdown wait: service application events, then park in
    /// the host runloop until a publisher signals past `seen` or
    /// `deadline` elapses. Owner finish/exit pokes wake this; the bound is
    /// the shutdown failure backstop, never a poll quantum.
    fn park_shutdown(
        app: &objc2_app_kit::NSApplication,
        wake: &crate::ffi::MainRunloopWake,
        seen: u64,
        deadline: Instant,
    ) {
        objc2::rc::autoreleasepool(|_| {
            crate::ffi::drain_app_events(app);
        });
        wake.park_until(seen, deadline);
    }

    /// Fresh host verdict for servicing one pending select-main
    /// ticket: session unlocked (the sticky hint tightening the fresh
    /// read), Secure Input not known active, and the frontmost app
    /// provably not the loginwindow. Evaluated only when a ticket is
    /// actually pending - shared by the live top-of-loop check and the
    /// shutdown drain, never run on idle turns with nothing pending.
    fn select_main_host_open(
        session_hint: Option<crate::controller_notifications::SessionHint>,
    ) -> bool {
        matches!(
            crate::controller_notifications::session_admission(
                crate::ffi::session_state().lock,
                session_hint,
            ),
            crate::ffi::SessionLock::Unlocked
        ) && crate::ffi::secure_input_known() != Some(true)
            && crate::ffi::frontmost_app()
                .is_some_and(|(_, bundle)| !crate::focus::is_loginwindow_bundle(&bundle))
    }

    /// Shutdown-drain servicing on main: consume at most one pending
    /// select-main ticket per call. The channel is in cleanup-only
    /// mode for the whole drain, so `service` itself refuses any
    /// normal ticket never-called and only cleanup-scope
    /// readback/close of an already-issued effect can dispatch; a
    /// host hold (locked/unknown session, Secure Input, loginwindow
    /// or unreadable frontmost) instead suppresses the pending ticket
    /// for this turn - no gate bypass - without leaving cleanup-only
    /// mode. A cleanup publication signals the shared wake, so the
    /// drain park also returns on the next cleanup round.
    fn service_select_main_drain(
        select_main: &crate::select_main_request::SelectMainRequestChannel,
        session_hint: Option<crate::controller_notifications::SessionHint>,
        mtm: objc2::MainThreadMarker,
    ) {
        // The host check and the dispatch callback both touch AppKit
        // (frontmost read, toggle, running-apps table) on this thread:
        // drain their autoreleased objects per ticket instead of
        // accumulating them across the shutdown drain parks.
        objc2::rc::autoreleasepool(|_| {
            if !select_main.has_pending() {
                return;
            }
            if select_main_host_open(session_hint) {
                let _ = select_main.service(|kind| crate::select_main_context::dispatch(mtm, kind));
            } else {
                select_main.suppress_pending();
            }
        });
    }

    /// Read the active keyboard layout on this (main) thread and publish
    /// the complete resolved table to the tap factory, whose owner takes
    /// it in one turn. Called only for the initial read and on a taken
    /// layout-change mark — never polled. Without layout data, publish the
    /// ANSI fallback rather than keeping a mapping from a different input
    /// source. The log carries only the static source-kind token.
    fn refresh_keyboard_layout(mtm: objc2::MainThreadMarker, factory: &TapTileFactory) {
        use crate::ffi::KeyboardLayoutSourceKind;
        let snapshot = crate::ffi::current_keyboard_layout_snapshot(mtm);
        let source = match snapshot.as_ref().map(|snapshot| snapshot.source) {
            Some(KeyboardLayoutSourceKind::CurrentLayout) => "current-layout",
            Some(KeyboardLayoutSourceKind::AsciiCapableFallback) => "ascii-capable-fallback",
            None => "us-ansi-fallback",
        };
        eprintln!("tiler-macos tile: keyboard-layout source={source}");
        factory.publish_keyboard_layout(crate::input_policy::KeyboardLayout::new(
            snapshot.map(|snapshot| snapshot.table),
        ));
    }

    /// Adopt one trailing append proof into lifecycle ownership
    /// (success or failure - the Space persists from the verified append).
    /// BOTH outcomes adopt: the drain took the exact-append proof exactly
    /// once, so lifecycle ownership can never double-adopt. The caller logs
    /// and reports the outcome.
    fn adopt_select_completion(
        handle: &crate::runtime::RuntimeHandle,
        trailing_lifecycle: &mut crate::workspace_select::TrailingLifecycle,
        completion: &crate::select_owner::SelectCompletion,
    ) {
        let _ = handle;
        if let Some(proof) = completion.proof.as_ref() {
            if let Err(reason) = trailing_lifecycle.adopt_created(proof.created) {
                eprintln!(
                    "tiler-macos dev trailing adopt sid={} refused reason={} complete=true",
                    proof.created, reason,
                );
            }
            eprintln!(
                "tiler-macos dev trailing adopted sid={} complete=true",
                proof.created,
            );
        }
    }

    /// Stage genuine issued evidence before requesting the owner's fresh
    /// selector read. An exact-current no-call needs that read, not an
    /// invented setter row; superseded preparation needs neither.
    fn report_select_completion(
        handle: &crate::runtime::RuntimeHandle,
        completion: &crate::select_owner::SelectCompletion,
        parked: bool,
    ) -> bool {
        let (Some(operation_id), Some(permit)) = (
            completion.operation_id.as_deref(),
            completion.issue_permit.as_ref(),
        ) else {
            return false;
        };
        let issued = permit.was_issued();
        if !parked && !issued && (completion.superseded || !permit.authorized()) {
            handle.abandon_select_completion(permit);
            return false;
        }
        let (setter, pre, post, baseline, post_member, creation, attempt_ms) =
            match completion.result.as_ref() {
                Ok(success) => (
                    success.setter,
                    success.pre,
                    success.post,
                    success.effect.baseline,
                    success.post_member.as_ref(),
                    success.creation.as_deref(),
                    success.attempt_ms,
                ),
                Err(failure) => (
                    failure.setter,
                    failure.pre,
                    failure.post,
                    failure.baseline,
                    None,
                    failure.creation.as_deref(),
                    failure.attempt_ms,
                ),
            };
        if let Some(creation) = creation {
            if issued {
                stage_select_creation(handle, creation, creation.witness());
            } else {
                handle.report_creation_attempt(
                    &creation.operation_id,
                    &creation.logical,
                    &creation.output.0,
                    creation.setter,
                    &creation.order_before,
                    &creation.order_after,
                    creation.created,
                    creation.attempt_ms,
                    creation.witness(),
                );
            }
        }
        if !completion.view_called {
            if !parked {
                handle.retire_select_no_call(permit);
            }
            return creation.is_some() || completion.result.is_ok();
        }
        let output = completion
            .target_output
            .as_ref()
            .expect("called select has a bound output");
        let workspace = completion
            .target_workspace
            .as_ref()
            .expect("called select has a bound workspace");
        use crate::runtime_types::SelectPhysical;
        let to_view = |physical: SelectPhysical| {
            (completion.detached_view || matches!(physical, SelectPhysical::Desktop(_)))
                .then(|| physical.to_view(output))
        };
        handle.stage_terminal_view_attempt(tiler_core::world_report::ViewAttempt {
            operation_id: operation_id.to_owned(),
            target_output: output.clone(),
            target_workspace: workspace.clone(),
            disposition: setter,
            pre: pre.and_then(to_view),
            post: post.and_then(to_view),
            baseline: baseline.and_then(to_view),
            post_member: post_member.filter(|_| completion.detached_view).cloned(),
            attempt_ms,
        });
        true
    }

    fn stage_select_creation(
        handle: &crate::runtime::RuntimeHandle,
        creation: &crate::workspace_select::CreationReport,
        witness: crate::runtime_types::CreationWitness,
    ) {
        handle.stage_terminal_creation_attempt(
            witness,
            &creation.operation_id,
            &creation.logical,
            creation.output.clone(),
            creation.setter,
            &creation.order_before,
            &creation.order_after,
            creation.created,
            creation.attempt_ms,
        );
    }

    /// Settle one terminal selection completion at shutdown with
    /// shutdown-site lines (adopt plus outcome report shared with the live
    /// poll above).
    fn settle_select_at_shutdown(
        handle: &crate::runtime::RuntimeHandle,
        trailing_lifecycle: &mut crate::workspace_select::TrailingLifecycle,
        completion: crate::select_owner::SelectCompletion,
        reaped: bool,
    ) {
        adopt_select_completion(handle, trailing_lifecycle, &completion);
        report_select_completion(handle, &completion, false);
        match completion.result.as_ref() {
            Ok(success) => {
                eprintln!(
                    "tiler-macos dev select settled at shutdown changed={} caffeinate_reaped={} complete=true",
                    success.effect.changed, reaped,
                );
            }
            Err(failure) if completion.superseded => {
                eprintln!(
                    "tiler-macos dev select superseded at shutdown reason={} complete=false",
                    failure.reason,
                );
            }
            Err(failure) => {
                eprintln!(
                    "tiler-macos dev select refused at shutdown reason={} complete=false",
                    failure.reason,
                );
            }
        }
    }

    /// Stop file for this exact run: shared by the watchdog, the startup
    /// check and the indicator's in-tracking menu check.
    fn run_stop_file(run_dir: &Option<String>) -> Option<std::path::PathBuf> {
        run_dir
            .as_deref()
            .filter(|dir| !dir.is_empty())
            .map(|dir| std::path::Path::new(dir).join("stop-requested"))
    }

    /// Owned production border carrier on the tile main thread: created on
    /// the first show, updated only on observed change, hidden on every
    /// false/unknown leg, destroyed here at run stop on every path (`Drop`
    /// runs on all returns past construction - the watchdog forced exit
    /// excepted, where the OS reaps the panel with the process). No app
    /// activation and no activation-policy call happen on this path; the
    /// fixture-accepted create/update/hide/show_above/destroy surface is
    /// the only AppKit touch.
    struct BorderCarrierGuard {
        carrier: Option<crate::ffi::BorderCarrier>,
        mtm: objc2::MainThreadMarker,
    }

    impl BorderCarrierGuard {
        fn new(mtm: objc2::MainThreadMarker) -> Self {
            Self { carrier: None, mtm }
        }

        /// Drive one controller effect: at most one panel call. Create and
        /// update failures forget the pushed state (the next tick retries)
        /// and count; transitions log one line each (static tokens plus
        /// geometry - never titles, bundles, or paths). `engine_placed`
        /// reports the tick's placement join on show/update lines (live
        /// placement-truth diagnosis); hide-only callers pass false.
        fn drive(
            &mut self,
            controller: &mut crate::border_runtime::BorderController,
            effect: crate::border_runtime::BorderEffect,
            accent: Option<crate::active_border::SystemAccent>,
            engine_placed: bool,
        ) {
            use crate::border_runtime::BorderEffect;
            match effect {
                BorderEffect::None => {}
                BorderEffect::Show {
                    target_wid,
                    reorder_above,
                    outer,
                    style,
                    color,
                } => {
                    let created = self.carrier.is_none();
                    let outcome = match self.carrier.as_ref() {
                        None => {
                            match crate::ffi::BorderCarrier::create(
                                self.mtm,
                                &style,
                                outer,
                                accent,
                                "OmniTiler active border",
                            ) {
                                Ok(carrier) => {
                                    carrier.show_above(self.mtm, target_wid as isize);
                                    self.carrier = Some(carrier);
                                    Ok(())
                                }
                                Err(reason) => Err(reason),
                            }
                        }
                        Some(carrier) => match carrier.update(self.mtm, &style, outer, accent) {
                            Ok(()) => {
                                if reorder_above {
                                    carrier.show_above(self.mtm, target_wid as isize);
                                }
                                Ok(())
                            }
                            Err(reason) => Err(reason),
                        },
                    };
                    match outcome {
                        Ok(()) => eprintln!(
                            "tiler-macos dev border {} outer={:.0},{:.0},{:.0},{:.0} color={} reorder={} lag={}ms placed={}",
                            if created { "show" } else { "update" },
                            outer.x,
                            outer.y,
                            outer.w,
                            outer.h,
                            crate::active_border::render_color(color),
                            reorder_above,
                            controller.last_apply_lag_ms(),
                            engine_placed,
                        ),
                        Err(reason) => {
                            controller.note_carrier_error();
                            eprintln!("tiler-macos dev border carrier-error reason={reason}");
                        }
                    }
                }
                BorderEffect::Hide => {
                    if let Some(carrier) = self.carrier.as_ref() {
                        carrier.hide(self.mtm);
                    }
                    eprintln!(
                        "tiler-macos dev border hide reason={}",
                        controller.hide_reason().unwrap_or("unknown")
                    );
                }
            }
        }
    }

    impl Drop for BorderCarrierGuard {
        fn drop(&mut self) {
            if let Some(carrier) = self.carrier.take() {
                carrier.destroy(self.mtm);
            }
        }
    }

    /// Pure segment-row assembly for one applied indicator render:
    /// projection rows (plus the legacy trailing slot, when given) each
    /// bound to its render-time click identity, with the pager miniature
    /// rows attached by row position. No AppKit: icons ride in parallel
    /// (resolved by the caller; `None` renders the plain number alone).
    /// The live tick's `push_native` renders exactly these rows through
    /// `WorkspaceIndicator::rebuild`, and the wiring test proves what the
    /// bar draws by calling this same function — disconnecting the tick
    /// from the production pager path changes this output and fails that
    /// test. Core spare rows render their own core ordinal exactly like
    /// any workspace segment (never `"+"`/`"+?"`); the legacy
    /// trailing slot never carries miniatures.
    /// Core rows additionally carry per-output GROUPS: one shared item
    /// renders every display's rows in arrangement order, separated by a
    /// non-clickable divider at each output change. The divider carries no
    /// title, no miniatures, no route (`position` 0, disabled), and its
    /// click payload can never resolve a row; it exists only as a render
    /// boundary, so a click still names exactly one row's output/Space.
    /// Titles render each row's OWN ordinal (per-group the same as the
    /// legacy single-display position).
    pub(crate) fn assemble_segment_rows(
        rows: &[crate::workspace_indicator::IndicatorRow],
        trailing: Option<(
            crate::workspace_indicator::TrailingSlot,
            crate::workspace_indicator::SpaceOccupancy,
            u64,
        )>,
        pager: &[(usize, Vec<crate::pager::MiniatureDraw>)],
        icons: &[Option<objc2::rc::Retained<objc2_app_kit::NSImage>>],
        generation: u64,
        revision: u64,
    ) -> Vec<crate::ffi::SegmentRow> {
        let mut out: Vec<crate::ffi::SegmentRow> =
            Vec::with_capacity(rows.len() + rows.len().saturating_sub(1));
        let mut previous_output: Option<&str> = None;
        for (row, icon) in rows
            .iter()
            .zip(icons.iter().chain(std::iter::repeat(&None)))
        {
            let row_output = row
                .core
                .as_ref()
                .map(|core| core.output.as_str())
                .or_else(|| {
                    row.fullscreen
                        .as_ref()
                        .map(|fullscreen| fullscreen.output.as_str())
                });
            if let Some(output) = row_output {
                if previous_output.is_some_and(|previous| previous != output) {
                    out.push(crate::ffi::SegmentRow {
                        position: 0,
                        ordinal: 0,
                        title: String::new(),
                        current: false,
                        enabled: false,
                        occupancy: crate::workspace_indicator::SpaceOccupancy::Empty,
                        miniatures: Vec::new(),
                        icon: None,
                        separator: true,
                        fullscreen: false,
                        click: crate::workspace_indicator::IndicatorClick {
                            kind: crate::workspace_indicator::IndicatorClickKind::Numbered,
                            position: 0,
                            expected_sid: 0,
                            ui_generation: generation,
                            topology_revision: revision,
                        },
                    });
                }
                previous_output = Some(output);
            }
            let miniatures = if row.fullscreen.is_some() {
                Vec::new()
            } else {
                pager
                    .iter()
                    .find(|(position, _)| *position == row.position)
                    .map(|(_, minis)| minis.clone())
                    .unwrap_or_default()
            };
            let title = if row.fullscreen.is_some() {
                crate::workspace_indicator::fullscreen_segment_title()
            } else {
                crate::workspace_indicator::segment_title(row.ordinal, row.occupancy)
            };
            let fullscreen = row.fullscreen.is_some();
            out.push(crate::ffi::SegmentRow {
                position: row.position,
                ordinal: row.ordinal,
                title,
                current: row.current,
                enabled: row.selectable,
                occupancy: row.occupancy,
                miniatures,
                icon: if fullscreen { None } else { icon.clone() },
                separator: false,
                fullscreen,
                click: crate::workspace_indicator::IndicatorClick {
                    kind: if fullscreen {
                        crate::workspace_indicator::IndicatorClickKind::Fullscreen
                    } else {
                        crate::workspace_indicator::IndicatorClickKind::Numbered
                    },
                    position: row.position,
                    expected_sid: row.sid,
                    ui_generation: generation,
                    topology_revision: revision,
                },
            });
        }
        if let Some((slot, last_occupancy, native_last)) = trailing {
            out.push(crate::ffi::SegmentRow {
                position: slot.position,
                ordinal: slot.position,
                title: crate::workspace_indicator::trailing_segment_title(slot, last_occupancy),
                current: false,
                enabled: last_occupancy == crate::workspace_indicator::SpaceOccupancy::Occupied,
                occupancy: last_occupancy,
                miniatures: Vec::new(),
                icon: None,
                separator: false,
                fullscreen: false,
                click: crate::workspace_indicator::IndicatorClick {
                    kind: crate::workspace_indicator::IndicatorClickKind::Trailing,
                    position: slot.position,
                    expected_sid: native_last,
                    ui_generation: generation,
                    topology_revision: revision,
                },
            });
        }
        out
    }

    /// Owned menu-bar indicator state on the tile main thread: one native
    /// status item showing every Space as a directly clickable segment in
    /// the bar itself (plus a mirror menu), driven change-only from the
    /// pure [`IndicatorDriver`] pipeline, plus the click-binding channel
    /// the per-segment AppKit targets forward into. Created only when the
    /// mode is not off; the status item itself exists only while the
    /// projection is visible (single display, provable row). Occupancy
    /// comes from the engine's retained domains (managed windows only -
    /// no independent desktop scan); the icon cache resolves
    /// representative bundles on rebuild only (no added polls). Teardown
    /// removes the item explicitly on every path (`Drop` runs on all
    /// returns past construction - the watchdog forced exit excepted,
    /// where the OS reaps the item with the process).
    ///
    /// [`IndicatorDriver`]: crate::workspace_indicator::IndicatorDriver
    ///
    /// The live-proof fixture
    /// ([`crate::workspace_indicator_proof`]) hosts this same guard
    /// directly (never a rebuilt lookalike): construction, tick, drain,
    /// and teardown below are `pub(crate)` for that harness.
    pub(crate) struct IndicatorGuard {
        mtm: objc2::MainThreadMarker,
        options: crate::workspace_indicator::IndicatorOptions,
        tx: Option<std::sync::mpsc::SyncSender<crate::workspace_indicator::IndicatorClick>>,
        rx: Option<std::sync::mpsc::Receiver<crate::workspace_indicator::IndicatorClick>>,
        /// Bounded toggle channel: the current-workspace menu item forwards
        /// its render-time binding here; a full queue drops instead of
        /// blocking the AppKit callback.
        toggle_tx:
            Option<std::sync::mpsc::SyncSender<crate::workspace_indicator::IndicatorToggleClick>>,
        toggle_rx:
            Option<std::sync::mpsc::Receiver<crate::workspace_indicator::IndicatorToggleClick>>,
        /// Single-slot sticky Quit latch shared with the native menu
        /// target (which requests on a pick): the loop reads it beside
        /// the exact-run watchdog stop and again before the drains
        /// (see `poll_quit`). No channel, so no pick can be dropped.
        quit_latch: std::sync::Arc<crate::workspace_indicator::IndicatorQuitLatch>,
        handle: Option<crate::ffi::WorkspaceIndicator>,
        /// Clicks already moved off the channel by the loop-top poll
        /// ([`Self::poll_pending_clicks`]): the poll is the wake truth
        /// (it runs the body on the event), this stash is what the
        /// drain consumes first. A body that cannot drain yet (no fresh
        /// row) leaves the stash intact for the next body.
        pending_clicks: std::collections::VecDeque<crate::workspace_indicator::IndicatorClick>,
        /// Exact-run stop file ([`run_stop_file`]) bound into every handle
        /// this guard creates: the presentation path arms a common-mode
        /// poll for it, so a stop requested while the mirror menu tracks
        /// still ends the run through the bounded stopped shutdown.
        stop_file: Option<std::path::PathBuf>,
        icons: std::collections::HashMap<String, objc2::rc::Retained<objc2_app_kit::NSImage>>,
        /// Pure controller state: driver, disarmed latch, and the bounded
        /// startup clock. Every admission decision delegates here so the
        /// re-arm and startup-deadline sequences stay offline-testable.
        controller: crate::workspace_indicator::IndicatorController,
    }

    /// One-line per-output trace of the render the item actually received:
    /// output boundaries follow the assembled native separators, and
    /// ordinal/current/enabled come from the rows passed to the renderer:
    /// `output:desktop|detached|unknown:current_ordinal_or_0:visible:selectable`
    /// (`-` for an empty list, groups joined by `;`). `detached` is the
    /// model's typed detached-home marker, not a pixel claim. Titles and
    /// SIDs are never logged. Empty (legacy-order) renders emit `-`; a tail
    /// reader therefore never mixes groups from adjacent rebuilds.
    pub(crate) fn render_groups<'a>(
        projection: &'a [crate::workspace_indicator::IndicatorRow],
        rendered: &'a [crate::ffi::SegmentRow],
    ) -> impl std::fmt::Display + 'a {
        std::fmt::from_fn(move |fmt| {
            let mut remaining = projection;
            let mut separator = "";
            for group in rendered.split(|row| row.separator) {
                let segments = match group.split_last() {
                    Some((last, head))
                        if last.click.kind
                            == crate::workspace_indicator::IndicatorClickKind::Trailing =>
                    {
                        head
                    }
                    _ => group,
                };
                let (rows, rest) = remaining.split_at(segments.len());
                remaining = rest;
                let Some(output) = rows.first().and_then(|row| row.core.as_ref()) else {
                    continue;
                };
                let (kind, ordinal) = rows
                    .iter()
                    .zip(segments)
                    .find(|(_, segment)| segment.current)
                    .map_or(("unknown", 0), |(row, segment)| {
                        let kind = if row.detached_current {
                            "detached"
                        } else {
                            "desktop"
                        };
                        (kind, segment.ordinal)
                    });
                write!(fmt, "{separator}{}:{kind}:{ordinal}:", output.output)?;
                write_ordinals(fmt, segments.iter().map(|row| row.ordinal))?;
                fmt.write_str(":")?;
                write_ordinals(
                    fmt,
                    segments
                        .iter()
                        .filter(|row| row.enabled)
                        .map(|row| row.ordinal),
                )?;
                separator = ";";
            }
            if separator.is_empty() {
                fmt.write_str("-")?;
            }
            Ok(())
        })
    }

    fn write_ordinals(
        fmt: &mut std::fmt::Formatter<'_>,
        mut ordinals: impl Iterator<Item = usize>,
    ) -> std::fmt::Result {
        let Some(first) = ordinals.next() else {
            return fmt.write_str("-");
        };
        write!(fmt, "{first}")?;
        for ordinal in ordinals {
            write!(fmt, ",{ordinal}")?;
        }
        Ok(())
    }

    impl IndicatorGuard {
        pub(crate) fn new(
            mtm: objc2::MainThreadMarker,
            options: crate::workspace_indicator::IndicatorOptions,
        ) -> Self {
            let controller = crate::workspace_indicator::IndicatorController::new(options.mode);
            let (tx, rx) = if controller.armed() {
                let (tx, rx) = std::sync::mpsc::sync_channel(16);
                (Some(tx), Some(rx))
            } else {
                (None, None)
            };
            let (toggle_tx, toggle_rx) = if controller.armed() {
                let (tx, rx) = std::sync::mpsc::sync_channel(16);
                (Some(tx), Some(rx))
            } else {
                (None, None)
            };
            Self {
                mtm,
                options,
                tx,
                rx,
                toggle_tx,
                toggle_rx,
                quit_latch: std::sync::Arc::new(
                    crate::workspace_indicator::IndicatorQuitLatch::default(),
                ),
                handle: None,
                pending_clicks: std::collections::VecDeque::new(),
                stop_file: None,
                icons: std::collections::HashMap::new(),
                controller,
            }
        }

        /// Bind the exact run's stop file once (before the first tick): the
        /// handle's menu presentation watches it in common run-loop modes,
        /// where AppKit's nested menu tracking keeps the main loop from
        /// polling it directly.
        pub(crate) fn set_stop_file(&mut self, stop_file: Option<std::path::PathBuf>) {
            self.stop_file = stop_file;
        }

        fn armed(&self) -> bool {
            self.controller.armed()
        }

        /// Whether a fresh revision/observation pair, the live accent, or a
        /// moved applied-reply indicator revision needs a rebuild (edge
        /// trigger for the occupancy query and frontmost read below: no
        /// engine round-trip and no extra reads on a steady cadence; the
        /// accent rides so a resolved-colour change repaints too, and the
        /// indicator revision repaints a toggle reply's checkmark before
        /// any topology tick). A disarmed item always schedules a tick so
        /// its matching capture can re-arm it even when the topology
        /// revision reverts to the cached render's own revision.
        fn needs_tick(
            &self,
            revision: u64,
            observations: u64,
            accent: Option<crate::active_border::SystemAccent>,
            indicator_revision: u64,
        ) -> bool {
            self.controller
                .needs_tick(revision, observations, accent, indicator_revision)
        }

        fn updates(&self) -> u64 {
            self.controller.updates()
        }

        fn clicks(&self) -> u64 {
            self.controller.clicks()
        }

        /// Explicit teardown: remove the status item and forget the cached
        /// render (the next good snapshot refreshes from scratch). The
        /// driver generation is NOT reset, so clicks queued before the
        /// teardown refuse as stale instead of dispatching under an unsafe
        /// context. The icon cache survives (bundle-keyed images stay
        /// valid).
        pub(crate) fn teardown(&mut self) {
            if let Some(handle) = self.handle.take() {
                handle.destroy(self.mtm);
            }
            self.controller.teardown();
        }

        /// Discard queued click bindings without dispatching (lock, Secure
        /// Input, and stale-topology paths refuse narrowly instead of
        /// switching under an unsafe context).
        fn discard_clicks(&mut self) {
            self.pending_clicks.clear();
            if let Some(rx) = self.rx.as_ref() {
                while rx.try_recv().is_ok() {}
            }
            if let Some(rx) = self.toggle_rx.as_ref() {
                while rx.try_recv().is_ok() {}
            }
        }

        fn hold_inputs(&mut self) {
            if !self.controller.inputs_disarmed()
                && let Some(handle) = self.handle.as_ref()
            {
                handle.disarm_inputs();
                self.controller.disarm();
            }
            self.discard_clicks();
        }

        /// Apply one fresh snapshot revision plus one consumed-accepted
        /// occupancy capture: first join the occupancy stamp, the pager
        /// snapshot stamp, and the live topology revision. Before startup
        /// settles only a coherent COMPLETE inventory capture may paint;
        /// afterwards a coherent incomplete capture paints truthful
        /// `Unknown`, while a torn (mixed epoch) pull keeps any existing
        /// item painted, disarms its inputs, and resumes on the matching
        /// accepted capture. Only a coherent render may then hide safely.
        /// Rebuild the projection only when the driver trigger
        /// fires (moved revision, published observation, changed live
        /// accent, or empty cache - never a blind per-cadence poll) and
        /// push it to the native item only on a changed render (change-only
        /// dedup inside the driver). The rows project DIRECT CORE ROWS:
        /// every pager workspace row of the single applied-reply screen in
        /// core order with core ids/ordinals/current (the coherent snapshot
        /// below names one reply, never a torn mix). Occupancy is
        /// retained-engine truth (managed windows only); any unproven frame
        /// renders `Unknown`. The pager miniatures resolve here too, by
        /// core workspace id with the loop's highlight style and the live
        /// accent: the same production inputs every paint uses, never a
        /// frozen boot snapshot. No occupancy-driven `+` slot is ever
        /// invented (the spare comes only from the reply's explicit
        /// trailing designation); an empty/unavailable pager hides safely
        /// with an explicit reason, never fabricating native rows. Counts,
        /// ordinals, and the UI generation in the log only; SIDs, PIDs,
        /// bundles, titles, and paths never appear.
        ///
        /// `detached` carries the applied reply's proven detached-fullscreen
        /// homes (same reply as `presentation`/`desires`): a display whose
        /// current native Space is a detached surface keeps its rows and
        /// highlights only the exact matched home, never an invented Desktop
        /// current. Desktop-only callers pass an empty slice.
        #[allow(clippy::too_many_arguments)]
        pub(crate) fn tick(
            &mut self,
            rows: &[crate::ffi::SlsDisplayRow],
            revision: u64,
            observations: u64,
            report: Option<crate::runtime::WorkspaceOccupancyReport>,
            render_capture: Option<&crate::runtime::IndicatorCaptureProvenance>,
            frontmost_pid: Option<u32>,
            presentation: &tiler_core::world_report::WorldPresentationV4,
            bindings: &[crate::pager::PagerWorkspaceBinding],
            desires: &[tiler_core::world_report::WorkspaceDesire],
            detached: &[crate::workspace_indicator::DetachedIndicatorCurrent],
            detached_stamp: &crate::workspace_indicator::FullscreenRenderStamp,
            core_generation: &str,
            highlight: &crate::pager_highlight::PagerHighlightStyle,
            accent: Option<crate::active_border::SystemAccent>,
            indicator_revision: u64,
        ) -> bool {
            if !self.needs_tick(revision, observations, accent, indicator_revision) {
                return false;
            }
            // Join the three captures before projecting anything: the
            // occupancy report and the pager snapshot must name the same
            // consumed accepted reply, and that reply must have observed
            // exactly this live topology revision. The startup deadline
            // lets a coherent but incomplete capture paint `Unknown` rows;
            // it never lets a torn pull paint. After settlement a torn pull
            // holds the item with inputs disarmed unless the live topology
            // has no retainable Desktop domain, in which case we hide it.
            let space_type = |sid: u64| crate::ffi::sls_space_type(sid).ok();
            let topology =
                crate::workspace_indicator::indicator_topology_evidence(rows, &space_type);
            let capture_verdict = self.controller.capture_verdict(
                report.as_ref(),
                render_capture,
                revision,
                topology,
            );
            match capture_verdict {
                crate::workspace_indicator::IndicatorCaptureVerdict::Paint => {}
                crate::workspace_indicator::IndicatorCaptureVerdict::Defer
                | crate::workspace_indicator::IndicatorCaptureVerdict::Hold => {
                    self.hold_inputs();
                    return false;
                }
                crate::workspace_indicator::IndicatorCaptureVerdict::Hide => {
                    // The live topology is provably unreportable and no
                    // coherent capture describes it. Replace the stale
                    // render with a hidden projection (the push below
                    // removes the native item) instead of holding a dead
                    // disarmed status item forever.
                    let hidden = crate::workspace_indicator::IndicatorProjection {
                        visible: false,
                        hidden_reason: Some(
                            "current topology has no reportable desktop domain; hiding instead of holding a stale item"
                                .to_owned(),
                        ),
                        title: String::new(),
                        rows: Vec::new(),
                        tiling: None,
                        menu_outputs: Vec::new(),
                    };
                    return match self.controller.apply_with_revision(
                        hidden,
                        None,
                        Vec::new(),
                        revision,
                        observations,
                        accent,
                        indicator_revision,
                    ) {
                        crate::workspace_indicator::DriverApply::Applied(generation) => {
                            self.push_native(generation, revision, None, &[]);
                            true
                        }
                        crate::workspace_indicator::DriverApply::Duplicate
                        | crate::workspace_indicator::DriverApply::Disarmed => false,
                    };
                }
            }
            let settled_before = self.controller.driver().settled();
            self.controller
                .driver_mut()
                .note_core_generation(core_generation);
            let trailing: Option<(
                crate::workspace_indicator::TrailingSlot,
                crate::workspace_indicator::SpaceOccupancy,
                u64,
            )> = None;
            // Resolve every SLS row's user-Space read once: the single
            // display path uses index 0 exactly as before, while the
            // grouped path joins per output and treats an unprovable read
            // as a safe-hide for that group only.
            let user_rows: Vec<Result<crate::workspace_select::SelectionSnapshot, String>> = (0
                ..rows.len())
                .map(|index| crate::workspace_select::user_row_from_rows(rows, index))
                .collect();
            let all_spaces: Vec<u64> = user_rows
                .iter()
                .flatten()
                .flat_map(|row| row.spaces.iter().copied())
                .collect();
            let (domains, complete) = Self::retained_domains(&report, revision);
            let summary = crate::workspace_indicator::summarize_retained(
                &all_spaces,
                &domains,
                complete,
                frontmost_pid,
            );
            let occupancy_of = |sid: u64| {
                summary
                    .iter()
                    .zip(all_spaces.iter())
                    .find(|(_, s)| **s == sid)
                    .map(|((o, _), _)| *o)
                    .unwrap_or(crate::workspace_indicator::SpaceOccupancy::Unknown)
            };
            let representative_of = |sid: u64| {
                summary
                    .iter()
                    .zip(all_spaces.iter())
                    .find(|(_, s)| **s == sid)
                    .and_then(|((_, r), _)| *r)
                    .and_then(|(pid, _)| {
                        i32::try_from(pid)
                            .ok()
                            .and_then(crate::ffi::bundle_id_for_pid)
                    })
            };
            // One shared item over every current display: the native
            // arrangement is read here (inside the needs-tick gate) and
            // joins the coherent core pager reply by exact output key. A
            // single display with one SLS row keeps the original
            // single-display projection verbatim (no separator, same
            // title, same spare arming); anything else takes the grouped
            // path, where unproven output-to-Space scope safe-hides that
            // group instead of guessing.
            let ns_displays = crate::ffi::ns_display_snapshot();
            let single_display = ns_displays
                .as_ref()
                .is_ok_and(|ns| ns.len() == 1 && rows.len() == 1);
            let projection = if single_display {
                match &user_rows[0] {
                    Ok(row) => {
                        // Core-order rows only. An empty/missing pager means no
                        // coherent core reply (paused, suspended, no reply yet):
                        // hide safely, never fabricate native rows under a game.
                        // The legacy native projection survives only for
                        // dedicated read-only diag/tests, never production.
                        if presentation.pager.is_empty() {
                            crate::workspace_indicator::IndicatorProjection {
                                visible: false,
                                hidden_reason: Some(
                                    "no coherent core pager reply; refusing native inference"
                                        .to_owned(),
                                ),
                                title: String::new(),
                                rows: Vec::new(),
                                tiling: None,
                                menu_outputs: Vec::new(),
                            }
                        } else {
                            crate::workspace_indicator::project_core_indicator_with_unhomed(
                                &presentation.pager,
                                desires,
                                rows.len(),
                                self.options.mode,
                                &occupancy_of,
                                &representative_of,
                                row,
                                detached,
                                &rows[0].spaces,
                                detached_stamp,
                                &space_type,
                            )
                            .unwrap_or_else(|reason| {
                                crate::workspace_indicator::IndicatorProjection {
                                    visible: false,
                                    hidden_reason: Some(reason),
                                    title: String::new(),
                                    rows: Vec::new(),
                                    tiling: None,
                                    menu_outputs: Vec::new(),
                                }
                            })
                        }
                    }
                    Err(reason) => crate::workspace_indicator::IndicatorProjection {
                        visible: false,
                        hidden_reason: Some(reason.clone()),
                        title: String::new(),
                        rows: Vec::new(),
                        tiling: None,
                        menu_outputs: Vec::new(),
                    },
                }
            } else if presentation.pager.is_empty() {
                // Multi-display or unreadable native identity with no core
                // reply: hide safely, never infer native rows.
                crate::workspace_indicator::IndicatorProjection {
                    visible: false,
                    hidden_reason: Some(
                        "no coherent core pager reply; refusing native inference".to_owned(),
                    ),
                    title: String::new(),
                    rows: Vec::new(),
                    tiling: None,
                    menu_outputs: Vec::new(),
                }
            } else {
                let ns = ns_displays.unwrap_or_default();
                let scoped: Vec<Option<crate::workspace_select::SelectionSnapshot>> = user_rows
                    .iter()
                    .map(|row| row.as_ref().ok().cloned())
                    .collect();
                crate::workspace_indicator::project_grouped_core_indicator_with_unhomed(
                    &presentation.pager,
                    desires,
                    &ns,
                    rows,
                    &scoped,
                    self.options.mode,
                    &occupancy_of,
                    &representative_of,
                    detached,
                    detached_stamp,
                    &space_type,
                )
                .unwrap_or_else(|reason| {
                    crate::workspace_indicator::IndicatorProjection {
                        visible: false,
                        hidden_reason: Some(reason),
                        title: String::new(),
                        rows: Vec::new(),
                        tiling: None,
                        menu_outputs: Vec::new(),
                    }
                })
            };
            // Representative icons resolve here (main-thread bundle cache,
            // only when the flag is on): the pager band layout below needs
            // the exact resolved presence so the drawable rects always
            // match the drawn column.
            let icons: Vec<Option<objc2::rc::Retained<objc2_app_kit::NSImage>>> = projection
                .rows
                .iter()
                .map(|row| {
                    if !self.options.icons {
                        return None;
                    }
                    row.representative.as_ref().and_then(|bundle| {
                        if let Some(cached) = self.icons.get(bundle) {
                            return Some(cached.clone());
                        }
                        let image = crate::ffi::ns_image_for_bundle(bundle)?;
                        self.icons.insert(bundle.clone(), image.clone());
                        Some(image)
                    })
                })
                .collect();
            // Pager miniature rows per rendered row, resolved from the
            // coherent snapshot with the loop's highlight style and the live
            // accent — the same production inputs every paint uses. Core
            // rows resolve by core workspace id (never an inferred native
            // slot); legacy native rows resolve by native SID. Keyed by row
            // position (unique per render). Band widths share the native
            // column rule, so layout matches the drawn segments exactly.
            let highlight_rgb = crate::pager::resolve_highlight(highlight, accent);
            let pager: Vec<(usize, Vec<crate::pager::MiniatureDraw>)> = projection
                .rows
                .iter()
                .zip(icons.iter())
                .map(|(row, icon)| {
                    let title =
                        crate::workspace_indicator::segment_title(row.ordinal, row.occupancy);
                    let wide = row.ordinal >= 10 || title.ends_with('?');
                    let band_w = if row.fullscreen.is_some() {
                        crate::workspace_indicator::segment_column_width(false, true)
                    } else {
                        crate::workspace_indicator::segment_column_width(icon.is_some(), wide)
                    };
                    let minis = if row.fullscreen.is_some() {
                        Vec::new()
                    } else {
                        match row.core.as_ref() {
                            Some(core) => crate::pager::indicator_miniatures_for_id(
                                presentation,
                                &core.workspace,
                                highlight_rgb,
                                band_w,
                                crate::workspace_indicator::MINIATURE_BAND_H,
                            ),
                            None => crate::pager::indicator_miniatures(
                                presentation,
                                bindings,
                                row.sid,
                                highlight_rgb,
                                band_w,
                                crate::workspace_indicator::MINIATURE_BAND_H,
                            ),
                        }
                    };
                    (row.position, minis)
                })
                .collect();
            match self.controller.apply_with_revision(
                projection,
                trailing.map(|(slot, occupancy, _)| (slot, occupancy)),
                pager,
                revision,
                observations,
                accent,
                indicator_revision,
            ) {
                crate::workspace_indicator::DriverApply::Applied(generation) => {
                    self.push_native(generation, revision, trailing, &icons);
                    if !settled_before {
                        // The verdict admitted this tick as a coherent
                        // accepted COMPLETE inventory capture or past the
                        // bounded startup deadline; startup ends here,
                        // never on an occupancy Unknown count.
                        self.controller.driver_mut().mark_settled();
                    }
                    true
                }
                crate::workspace_indicator::DriverApply::Duplicate => {
                    // A held mixed-revision tick disarmed the existing item
                    // without touching the driver cache. If the matching
                    // accepted capture leaves the render identical the
                    // apply dedups, so re-arm the surviving handle from the
                    // cached render explicitly; otherwise the item would
                    // stay inert until its content changed.
                    if self.controller.should_rearm_duplicate() {
                        self.controller.rearm();
                        self.push_native(
                            self.controller.driver().generation(),
                            revision,
                            trailing,
                            &icons,
                        );
                        true
                    } else {
                        false
                    }
                }
                crate::workspace_indicator::DriverApply::Disarmed => false,
            }
        }

        /// Map one retained occupancy report onto the live revision: the
        /// per-Space retained domains plus whether the consumed-accepted
        /// capture proved a complete inventory under this exact revision
        /// (report present, homed under the live revision, and stamped
        /// complete by the accepted report — never an occupancy `Unknown`
        /// count). Anything else - no report, timed-out query, revision
        /// drift, incomplete inventory - is incomplete, and the summary
        /// renders `Unknown` throughout. Domains whose workspace key does
        /// not parse to a SID are dropped here (the summary names the
        /// coverage gap `Unknown`, never empty). A complete capture that
        /// lacks a domain still paints `Unknown` for that live Space:
        /// intrinsic, not a reason to withhold.
        fn retained_domains(
            report: &Option<crate::runtime::WorkspaceOccupancyReport>,
            revision: u64,
        ) -> (Vec<crate::workspace_indicator::RetainedDomainState>, bool) {
            let Some(report) = report else {
                return (Vec::new(), false);
            };
            if !report.context_present
                || report.context_revision != revision
                || !report
                    .provenance
                    .as_ref()
                    .is_some_and(|provenance| provenance.inventory_complete)
            {
                return (Vec::new(), false);
            }
            let mut domains = Vec::with_capacity(report.domains.len());
            for domain in &report.domains {
                let Some(sid) = domain
                    .workspace
                    .strip_prefix("space-")
                    .and_then(|n| n.parse::<u64>().ok())
                    .filter(|sid| *sid != 0)
                else {
                    continue;
                };
                domains.push(crate::workspace_indicator::RetainedDomainState {
                    sid,
                    members: domain.members.clone(),
                });
            }
            (domains, true)
        }

        /// Push the driver's current render to the native item (create plus
        /// one atomic segment/menu rebuild, or removal on hidden). Every
        /// segment binds its immutable render-time click
        /// (`ui_generation` + `topology_revision` ride into the engine
        /// claim and the drain). Icons resolve per bundle through a
        /// main-thread cache when the flag is on; any unreadable icon
        /// renders the plain number instead. The button title clears:
        /// the segments carry every ordinal. The trailing action slot
        /// (when the pure projection offers one) renders one extra
        /// segment after the existing rows: `"+"` live when the last
        /// Space is proven occupied (pressing appends), `"+?"` disabled
        /// when occupancy is unknown (shown unavailable, never falsely
        /// empty - the drain refuses unknown instead of appending).
        /// Proven-empty last reuses the existing slot with no extra
        /// segment. The trailing click carries kind Trailing with position
        /// `render_len + 1` and the render-time NATIVE last SID
        /// (the true native row identity, never the filtered projection's
        /// last row), fenced at drain by [`crate::workspace_indicator::resolve_indicator_click`]
        /// plus the same guarded engine lane (capability-disabled drains
        /// refuse at admission; the slot renders only while armed).
        fn push_native(
            &mut self,
            generation: u64,
            revision: u64,
            trailing: Option<(
                crate::workspace_indicator::TrailingSlot,
                crate::workspace_indicator::SpaceOccupancy,
                u64,
            )>,
            icons: &[Option<objc2::rc::Retained<objc2_app_kit::NSImage>>],
        ) {
            let Some(projection) = self.controller.driver().last().cloned() else {
                return;
            };
            if !projection.visible {
                if let Some(handle) = self.handle.take() {
                    handle.destroy(self.mtm);
                }
                eprintln!(
                    "tiler-macos dev indicator hidden reason={} complete=true",
                    projection.hidden_reason.as_deref().unwrap_or("unknown"),
                );
                return;
            }
            if self.handle.is_none() {
                let Some(tx) = self.tx.clone() else {
                    return;
                };
                let Some(toggle_tx) = self.toggle_tx.clone() else {
                    return;
                };
                match crate::ffi::WorkspaceIndicator::create(
                    self.mtm,
                    "",
                    tx,
                    toggle_tx,
                    std::sync::Arc::clone(&self.quit_latch),
                ) {
                    Ok(handle) => {
                        if let Some(stop_file) = self.stop_file.clone() {
                            handle.watch_stop_file(stop_file);
                        }
                        self.handle = Some(handle);
                    }
                    Err(reason) => {
                        eprintln!(
                            "tiler-macos dev indicator create refused reason={} complete=false",
                            reason,
                        );
                        // Forget the render so the next cadence retries
                        // from scratch (the generation still advances, so
                        // nothing queued can validate against a render that
                        // never reached the bar).
                        self.controller.forget_render();
                        return;
                    }
                }
            }
            let Some(handle) = self.handle.as_ref() else {
                return;
            };
            handle.set_title(self.mtm, "");
            let rows = assemble_segment_rows(
                &projection.rows,
                trailing,
                self.controller.driver().last_pager(),
                icons,
                generation,
                revision,
            );
            // The mirror menu renders the shared app-menu rows built in
            // the portable layer from this same projection (production
            // state: current from the proven tiling mode, defaults
            // unknown, Settings unavailable, Quit supported in-process).
            // The input is built once here and the mapped rows borrow
            // its labels for the rebuild call - no label clones.
            let input = crate::workspace_indicator::app_menu_input(
                &projection.rows,
                trailing.map(|(slot, occupancy, _)| (slot, occupancy)),
                &crate::workspace_indicator::IndicatorMenuState::production(projection.tiling),
                &projection.menu_outputs,
            );
            let menu_rows = crate::workspace_indicator::indicator_menu_rows(
                &input,
                &projection.rows,
                trailing.map(|(slot, occupancy, _)| (slot, occupancy)),
                generation,
            );
            handle.rebuild(self.mtm, &rows, &menu_rows);
            let occupied = projection
                .rows
                .iter()
                .filter(|r| r.occupancy == crate::workspace_indicator::SpaceOccupancy::Occupied)
                .count();
            let unknown = projection
                .rows
                .iter()
                .filter(|r| r.occupancy == crate::workspace_indicator::SpaceOccupancy::Unknown)
                .count();
            let current = projection
                .rows
                .iter()
                .find(|r| r.current)
                .map(|r| r.position)
                .unwrap_or(0);
            eprintln!(
                "tiler-macos dev indicator rows={} current={} occupied={} unknown={} trailing={} generation={} groups={} complete=true",
                projection.rows.len(),
                current,
                occupied,
                unknown,
                u8::from(trailing.is_some()),
                generation,
                render_groups(&projection.rows, &rows),
            );
        }

        /// Loop-top click poll: move every queued click off the channel
        /// into the guard stash and report whether any arrived, so the
        /// main loop wakes the body on the event instead of a periodic
        /// tick. Nothing dispatches here — the stash is drained (fenced
        /// fresh) by [`Self::drain_clicks`] in the body it woke.
        fn poll_pending_clicks(&mut self) -> bool {
            let before = self.pending_clicks.len();
            if let Some(rx) = self.rx.as_ref() {
                while let Ok(click) = rx.try_recv() {
                    self.pending_clicks.push_back(click);
                }
            }
            self.pending_clicks.len() != before
        }

        /// Read the sticky Quit latch: the loop checks this at its top,
        /// beside the exact-run watchdog stop, and again immediately
        /// before the workspace/toggle drains (an AppKit service point
        /// earlier in the body could re-enter the menu), so a Quit pick
        /// wins over queued or racing picks and takes the same stopped
        /// cleanup. No wake poke or timer is added: like indicator
        /// clicks, the pick lands during the menu's own event turn
        /// (tracking inside the idle park / loop-top pump), whose return
        /// re-enters the loop where these checks run. Unlike
        /// workspace/toggle picks the latch is never discarded by
        /// holds: once requested it stands.
        fn poll_quit(&self) -> bool {
            self.quit_latch.requested()
        }

        /// Drain queued click bindings. Core-order rows resolve through the
        /// driver's generation-scoped side-table (the rendered rows carry
        /// the immutable core output/id/binding/designation): the click
        /// payload must still name the rendered row's own position and
        /// anchor SID and the row must still be `selectable` (forged clicks
        /// and disabled past-nine rows refuse), then the UI generation
        /// plus the topology revision fence (rebuilt UI or moved topology
        /// refuses), then the coherent latest reply must still name the
        /// same id with the same binding and designation under the same
        /// core generation — stale renders, arrived bindings, marker loss,
        /// and core-generation moves all refuse before any backend touch.
        /// Verified clicks dispatch the existing
        /// `WorldCommand::SelectWorkspace` for the EXACT rendered core id
        /// (never a positional reinterpretation, never `SelectTrailing`).
        /// Unbound non-spare rows refuse as pending backing. Legacy
        /// native-order rows keep the positional path unchanged. Every path
        /// submits through the guarded engine lane with its immutable
        /// binding — the same gates as a tap select, the same main-thread
        /// drain, the same verified arrival. Refusals log the honest
        /// bounded reason (position/kind tokens plus the refusing fence,
        /// never SIDs). Positions and outcome tokens in the log only.
        fn drain_clicks(
            &mut self,
            fresh: Option<&crate::workspace_select::SelectionSnapshot>,
            fresh_rows: &[crate::ffi::SlsDisplayRow],
            fresh_revision: u64,
            runtime: &crate::runtime::RuntimeHandle,
        ) {
            let Some(rx) = self.rx.as_ref() else {
                return;
            };
            // A mixed-capture hold disarmed the item: queued clicks were
            // accepted against a render the live topology no longer
            // matches, so drop them instead of dispatching under it.
            if self.controller.inputs_disarmed() {
                self.discard_clicks();
                return;
            }
            if self.controller.driver().last().is_none() {
                self.discard_clicks();
                return;
            }
            let current_generation = self.controller.driver().generation();
            // Stash first (the loop-top poll moved these off the channel
            // to wake this body), then anything that landed since.
            let mut clicks: Vec<crate::workspace_indicator::IndicatorClick> =
                self.pending_clicks.drain(..).collect();
            while let Ok(click) = rx.try_recv() {
                clicks.push(click);
            }
            for click in clicks {
                let position = click.position;
                let kind = click.kind.as_str();
                let rendered = self.controller.driver().last().and_then(|projection| {
                    // A hidden render carries no clickable rows: refuse every
                    // queued click instead of falling back to a positional
                    // native select under a game/pause.
                    if !projection.visible {
                        return None;
                    }
                    projection.rows.iter().find(|row| row.position == position)
                });
                let Some(rendered) = rendered else {
                    eprintln!(
                        "tiler-macos dev indicator click kind={} position={} discarded reason={}",
                        kind,
                        position,
                        crate::workspace_indicator::bound_click_discard_reason(
                            "stale workspace click discarded: rendered row no longer present; no select dispatched",
                        ),
                    );
                    continue;
                };
                let action = if rendered.fullscreen.is_some() {
                    self.resolve_fullscreen_target(
                        rendered,
                        click,
                        current_generation,
                        fresh_revision,
                        fresh_rows,
                        runtime,
                    )
                } else {
                    match rendered.core.clone() {
                        Some(_) => self.resolve_core_target(
                            rendered,
                            click,
                            current_generation,
                            fresh_revision,
                            fresh_rows,
                            runtime,
                        ),
                        None => match fresh {
                            Some(fresh) => {
                                crate::workspace_indicator::resolve_indicator_click(
                                    click,
                                    current_generation,
                                    &fresh.spaces,
                                    fresh_revision,
                                    crate::workspace_input::TRAILING_CAPABILITY_ENABLED,
                                )
                            }
                            None => Err(
                                "legacy workspace click discarded: native row unreadable; no select dispatched"
                                    .to_owned(),
                            ),
                        },
                    }
                };
                // A current fullscreen slot submits through the same
                // ordinary detached command as any other slot: the core
                // settles it as redundant with no native work, and the
                // drain re-reads the exact surface/member before
                // reporting that outcome. No click is consumed locally.
                match action {
                    Ok(action) => {
                        let id = crate::workspace_input::workspace_action_id(&action)
                            .unwrap_or("unknown-select");
                        match runtime.submit_indicator_select(
                            action,
                            click.expected_sid,
                            click.ui_generation,
                            click.topology_revision,
                        ) {
                            crate::runtime::SubmitOutcome::Accepted => {
                                self.controller.driver_mut().click_submitted();
                                eprintln!(
                                    "tiler-macos dev indicator click action={} position={} submitted=true",
                                    id, position,
                                );
                            }
                            _ => {
                                eprintln!(
                                    "tiler-macos dev indicator click action={} position={} submitted=false",
                                    id, position,
                                );
                            }
                        }
                    }
                    Err(reason) => {
                        eprintln!(
                            "tiler-macos dev indicator click kind={} position={} discarded reason={}",
                            kind,
                            position,
                            crate::workspace_indicator::bound_click_discard_reason(&reason),
                        );
                    }
                }
            }
        }

        /// Drain queued current-workspace tiling-toggle bindings. Any queued
        /// toggle is discarded when no render is cached or the cached render
        /// is hidden (same rule as clicks: never toggle under a game or
        /// pause). Otherwise the render-time generation is compared against
        /// the current one and an accepted binding submits the explicit
        /// [`crate::runtime_types::InputSemanticAction::IndicatorToggleWorkspaceTiling`]
        /// through the guarded input lane — no position, SID, or ordinal is
        /// consulted, so the engine resolves the exact target at execution.
        /// Refusals and
        /// dedup drops log bounded static tokens only.
        fn drain_toggles(&mut self, runtime: &crate::runtime::RuntimeHandle) {
            let Some(rx) = self.toggle_rx.as_ref() else {
                return;
            };
            // A disarmed item must not toggle either: the render's
            // generation still matches but the live topology does not.
            if self.controller.inputs_disarmed() {
                self.discard_clicks();
                return;
            }
            if self.controller.driver().last().is_none() {
                self.discard_clicks();
                return;
            }
            if !self
                .controller
                .driver()
                .last()
                .is_some_and(|projection| projection.visible)
            {
                self.discard_clicks();
                return;
            }
            let current_generation = self.controller.driver().generation();
            let mut submit = |action: crate::runtime_types::InputSemanticAction| -> bool {
                matches!(
                    runtime.submit_input_action(action),
                    crate::runtime::SubmitOutcome::Accepted
                )
            };
            let _ = drain_toggle_clicks(
                self.controller.driver_mut(),
                rx,
                current_generation,
                &mut submit,
            );
        }

        /// Verify one unhomed fullscreen slot click against the render plus
        /// the fresh native row of the clicked output. Delegates to the
        /// portable [`crate::workspace_indicator::verify_fullscreen_slot_click`]
        /// with the exact display joined by output UUID and the same
        /// read's typed Space classification: the click must name the
        /// rendered slot position and SID, that SID must still appear
        /// exactly once as a native fullscreen Space on the clicked
        /// output, and the render generation plus topology revision must
        /// still hold. The returned action names the exact core output and
        /// detached surface plus the rendered reply stamp; it submits as
        /// the ordinary detached command and the native drain revalidates
        /// the reply-bound destination before dispatch.
        fn resolve_fullscreen_target(
            &self,
            rendered: &crate::workspace_indicator::IndicatorRow,
            click: crate::workspace_indicator::IndicatorClick,
            current_generation: u64,
            fresh_revision: u64,
            fresh_rows: &[crate::ffi::SlsDisplayRow],
            runtime: &crate::runtime::RuntimeHandle,
        ) -> Result<crate::runtime_types::InputSemanticAction, String> {
            let Some(fullscreen) = rendered.fullscreen.as_ref() else {
                return Err(
                    "stale fullscreen slot click discarded: rendered row carries no fullscreen identity; no select dispatched"
                        .to_owned(),
                );
            };
            let Some(published) = runtime.published_display_inputs() else {
                return Err(
                    "fullscreen slot click discarded: published display legs unavailable; no select dispatched"
                        .to_owned(),
                );
            };
            let (index, _, _) = crate::topology::display_index_for_output(
                &published.displays,
                fresh_rows,
                &fullscreen.output,
            )?;
            let fresh_row = fresh_rows.get(index).ok_or_else(|| {
                format!(
                    "fullscreen slot click discarded: output {} row unreadable; no select dispatched",
                    fullscreen.output
                )
            })?;
            let space_type = crate::ffi::sls_space_type(fullscreen.sid).ok();
            crate::workspace_indicator::verify_fullscreen_slot_click(
                click,
                rendered,
                current_generation,
                fresh_revision,
                &fresh_row.spaces,
                space_type,
            )
        }

        /// Verify one core-row click against the render plus the coherent
        /// latest reply, returning the exact-id select action. Delegates to
        /// the portable [`crate::workspace_indicator::verify_core_row_click`]
        /// with the render-time core generation plus the coherent snapshot:
        /// the UI generation plus the topology revision fence first, then
        /// the rendered payload identity and `selectable` (forged clicks
        /// and disabled past-nine rows refuse), then the coherent latest
        /// reply must still name the same id with the same binding and
        /// designation under the same core generation. The returned action
        /// selects exactly that core id through the existing
        /// `SelectWorkspace` route — the native anchor stays a freshness
        /// fence only, never the actuation target, and the existing
        /// unbound-creation seam consumes the reply's explicit creation
        /// desire downstream.
        fn resolve_core_target(
            &self,
            rendered: &crate::workspace_indicator::IndicatorRow,
            click: crate::workspace_indicator::IndicatorClick,
            current_generation: u64,
            fresh_revision: u64,
            fresh_rows: &[crate::ffi::SlsDisplayRow],
            runtime: &crate::runtime::RuntimeHandle,
        ) -> Result<crate::runtime_types::InputSemanticAction, String> {
            let (presentation, _, desires, snapshot_generation) = runtime.last_indicator_snapshot();
            let action = crate::workspace_indicator::verify_core_row_click(
                click,
                rendered,
                current_generation,
                fresh_revision,
                self.controller.driver().last_core_generation(),
                &presentation,
                &desires,
                &snapshot_generation,
            )?;
            // Grouped rows must still name a native SID that belongs to the
            // clicked output's fresh user row: a rehome, stale held binding,
            // or arrangement change refuses before the engine is asked.
            // Single-display rows keep their existing verification path.
            let published = runtime.published_display_inputs();
            if let crate::runtime_types::InputSemanticAction::IndicatorSelectWorkspace {
                output,
                ..
            } = &action
                && published
                    .as_ref()
                    .is_some_and(|published| published.displays.len() > 1)
            {
                let Some(core) = rendered.core.as_ref() else {
                    return Err(
                        "grouped workspace click discarded: rendered row has no core identity; no select dispatched"
                            .to_owned(),
                    );
                };
                if !core.spare {
                    let published = published.as_ref().ok_or_else(|| {
                        "grouped workspace click discarded: published display legs unavailable; no select dispatched"
                            .to_owned()
                    })?;
                    let (display, _, _) = crate::topology::display_index_for_output(
                        &published.displays,
                        fresh_rows,
                        output,
                    )?;
                    let row =
                        crate::workspace_select::user_row_from_rows(fresh_rows, display).map_err(
                            |reason| {
                                format!(
                                    "grouped workspace click discarded: output {output} row unreadable ({reason}); no select dispatched"
                                )
                            },
                        )?;
                    if row
                        .spaces
                        .iter()
                        .filter(|sid| **sid == rendered.sid)
                        .count()
                        != 1
                    {
                        return Err(format!(
                            "stale grouped workspace click discarded: bound Space {} is not uniquely in output {output}'s fresh row; no select dispatched",
                            rendered.sid
                        ));
                    }
                }
            }
            Ok(action)
        }

        /// Live segment readbacks off the actual AppKit buttons (title,
        /// tag, current, enabled, occupancy word, bold, icon presence,
        /// alpha, screen frame); empty without a rendered item. The
        /// live-proof harness reads appearance here, never a cached model.
        pub(crate) fn segment_snapshot(&self) -> Vec<crate::ffi::SegmentReadback> {
            self.handle
                .as_ref()
                .map(|handle| handle.segment_snapshot())
                .unwrap_or_default()
        }

        /// Live click-target bindings in render order: `(position,
        /// expected SID, UI generation, topology revision, slot kind)`
        /// off the actual retained target objects. Empty without a
        /// rendered item.
        pub(crate) fn segment_targets(
            &self,
        ) -> Vec<(
            usize,
            u64,
            u64,
            u64,
            crate::workspace_indicator::IndicatorClickKind,
        )> {
            self.handle
                .as_ref()
                .map(|handle| handle.segment_targets())
                .unwrap_or_default()
        }

        /// Menu row titles in live order; empty without a rendered item.
        pub(crate) fn row_titles(&self) -> Vec<String> {
            self.handle
                .as_ref()
                .map(|handle| handle.row_titles())
                .unwrap_or_default()
        }

        /// Native status-item button frame in screen coordinates, or `None`
        /// without a rendered item.
        pub(crate) fn status_frame(&self) -> Option<(f64, f64, f64, f64)> {
            self.handle.as_ref()?.status_frame()
        }

        /// Nonblocking take of one delivered click binding forwarded by
        /// the per-segment AppKit targets (`None` when nothing was
        /// clicked). The live-proof harness resolves the binding through
        /// the product lane itself; the tile cadence keeps draining
        /// through its own path.
        pub(crate) fn try_recv_click(&self) -> Option<crate::workspace_indicator::IndicatorClick> {
            self.rx.as_ref()?.try_recv().ok()
        }

        /// Diagnostic-only trailing-click injection for
        /// `--diag-trailing-click`: copy the ACTUAL rendered trailing
        /// binding off the live AppKit targets via
        /// [`crate::workspace_indicator::diag_rendered_trailing_click`]
        /// (never reconstructed, never a direct select-0 substitute; a
        /// disabled `+?` slot or a missing slot refuses instead of
        /// injecting) and loop it back through the same click channel an
        /// AppKit press would use. Returns a metadata-only token line
        /// (position/kind tokens, never SIDs) for the run log. The normal
        /// [`Self::drain_clicks`] path still fences the binding fresh
        /// (kind, generation, revision, row identity, capability gate)
        /// plus engine admission plus verified arrival, so this injection
        /// is necessary but never sufficient for a switch.
        pub(crate) fn diag_inject_rendered_trailing(&self) -> Result<String, String> {
            let tx = self.tx.as_ref().ok_or_else(|| {
                "diag-trailing-click: indicator disarmed (off mode); nothing injected".to_owned()
            })?;
            let targets = self.segment_targets();
            let snapshot = self.segment_snapshot();
            let click =
                crate::workspace_indicator::diag_rendered_trailing_click(&targets, &|position| {
                    snapshot
                        .iter()
                        .any(|readback| readback.position == position && readback.enabled)
                })
                .ok_or_else(|| {
                    "diag-trailing-click: no live trailing slot rendered; nothing injected"
                        .to_owned()
                })?;
            let position = click.position;
            let kind = click.kind.as_str();
            tx.try_send(click).map_err(|e| {
                format!("diag-trailing-click: channel refused the binding ({e}); nothing injected")
            })?;
            Ok(format!(
                "tiler-macos dev diag-trailing-click kind={kind} position={position} injected=true complete=false"
            ))
        }
    }

    impl Drop for IndicatorGuard {
        fn drop(&mut self) {
            if let Some(handle) = self.handle.take() {
                handle.destroy(self.mtm);
            }
        }
    }

    /// Minimum interval between publisher-woken border-only joins: AX
    /// notification bursts re-join at most this often (never topology or
    /// tiling at AX frequency). The event-driven park below wakes per
    /// event, so this throttle only caps pathological bursts.
    const BORDER_FAST_MIN: Duration = Duration::from_millis(33);
    /// Pure border fast-path gate over explicit inputs (fake-clock
    /// testable): enabled runs re-join only on publisher dirt with the
    /// throttle satisfied. The caller peeks (never takes) here - the take
    /// happens only on a joining tick, so a throttled burst never loses
    /// its wakeup (the conditional recovery cadence stays the backstop).
    fn border_fast_due(enabled: bool, dirty: bool, elapsed: Duration) -> bool {
        enabled && dirty && elapsed >= BORDER_FAST_MIN
    }

    /// Publish on a Space notification or a scheduled display refresh.
    /// An absent slot recovers from the next good snapshot without a
    /// notification; a quiet poll leaves a populated slot untouched.
    fn display_publish_due(display_notified: bool, slot_populated: bool) -> bool {
        display_notified || !slot_populated
    }

    #[derive(Default)]
    struct DisplayRefresh {
        next: Option<Instant>,
        recheck: bool,
    }

    impl DisplayRefresh {
        fn notify(&mut self, now: Instant) {
            // AppKit reports display changes in bursts; read at the trailing
            // edge rather than publishing a refresh for every member.
            self.next = Some(now + Duration::from_millis(50));
            self.recheck = true;
        }

        fn due(&self, now: Instant) -> bool {
            self.next.is_some_and(|next| now >= next)
        }

        fn take_due(&mut self, now: Instant) -> bool {
            if !self.due(now) {
                return false;
            }
            // SLS may still report the rehomed order at the AppKit edge
            // before all returning displays have joined. Allow one normal
            // cadence interval for that second delivery, never poll for it.
            self.next = std::mem::take(&mut self.recheck).then(|| now + DISPLAY_RECHECK);
            true
        }
    }

    /// Genuine reasons to arm conditional recovery (pure, testable):
    /// - `receipts`: a creation receipt is retained awaiting a fresh-row
    ///   observe (owners poke only at terminal stage, never on receipt
    ///   completion), or the engine still owes one (shared hint, or a
    ///   native creation job queued engine-side with no local pending
    ///   twin).
    /// - `effects_inflight`: an effect is unpolled; Secure Input onset
    ///   has no poke and cancelling an inflight selection is body-side.
    /// - `presentation_consumer`: border enabled (default on) or the
    ///   indicator armed (default `All`); border publishes and
    ///   indicator revision/accent/observation moves evidence no poke,
    ///   so their 1 s bounds need this polling cadence.
    /// - `topology_unavailable`: no good snapshot/display slot; the next
    ///   good read recovers without a notification.
    ///
    /// Gate-held stashes survive unconsumed and re-enter via the event
    /// gate; a firing consumed by a held body re-arms on the same tick
    /// at the next loop top. Evaluation is in-memory only.
    #[derive(Debug, Clone, Copy, Default)]
    struct RecoveryReasons {
        receipts: bool,
        effects_inflight: bool,
        presentation_consumer: bool,
        topology_unavailable: bool,
    }

    fn recovery_pending(reasons: RecoveryReasons) -> bool {
        reasons.receipts
            || reasons.effects_inflight
            || reasons.presentation_consumer
            || reasons.topology_unavailable
    }

    /// Conditional recovery on the shared process grid: armed only while
    /// [`recovery_pending`] holds. Fresh arm and due firing both take
    /// `grid.at_or_before(now + HOST_EVENT_FALLBACK)` (the next tick,
    /// ≤1 s away, never extending the bound); arming while armed is a
    /// no-op, so event bodies preserve the deadline. Quiescent loops
    /// disarm; a late firing computes from the actual wake instant, so
    /// missed ticks coalesce into one firing with no catch-up burst.
    #[derive(Debug, Clone, Copy)]
    struct RecoveryCadence {
        grid: HostRecoveryGrid,
        next: Option<Instant>,
    }

    impl RecoveryCadence {
        fn new(grid: HostRecoveryGrid) -> Self {
            Self { grid, next: None }
        }

        fn due(&self, now: Instant) -> bool {
            self.next.is_some_and(|next| now >= next)
        }

        fn deadline(&self) -> Option<Instant> {
            self.next
        }

        fn arm(&mut self, now: Instant) {
            if self.next.is_none() {
                self.next = Some(self.grid.at_or_before(now + HOST_EVENT_FALLBACK));
            }
        }

        fn disarm(&mut self) {
            self.next = None;
        }

        fn fire(&mut self, now: Instant) {
            if self.due(now) {
                self.next = Some(self.grid.at_or_before(now + HOST_EVENT_FALLBACK));
            }
        }
    }

    /// Discovery deadline on the shared grid: notifications run a pass on
    /// the event; the backstop is the latest grid tick at or before
    /// `now + DISCOVERY_BACKSTOP` (≤5 s, never extended); startup is
    /// immediate. Refused-launch retries are unchanged (250 ms, bounded).
    #[derive(Debug, Clone, Copy)]
    struct DiscoverySchedule {
        grid: HostRecoveryGrid,
        next: Instant,
        retries_left: u32,
        retry_pending: bool,
    }

    impl DiscoverySchedule {
        fn new(grid: HostRecoveryGrid, now: Instant) -> Self {
            Self {
                grid,
                next: now,
                retries_left: DISCOVERY_MAX_RETRIES,
                retry_pending: false,
            }
        }

        fn due(&self, now: Instant) -> bool {
            now >= self.next
        }

        fn deadline(&self) -> Instant {
            self.next
        }

        /// Whether the due pass is a retry of a refused chain (its
        /// budget carries over instead of resetting).
        fn via_retry(&self) -> bool {
            self.retry_pending
        }

        /// Begin a pass: the next deadline is the backstop from now,
        /// unless the pass refuses (see [`Self::note_refused`]). A
        /// non-retry pass re-arms the full retry budget.
        fn begin_pass(&mut self, now: Instant, via_retry: bool) {
            if !via_retry {
                self.retries_left = DISCOVERY_MAX_RETRIES;
            }
            self.retry_pending = false;
            self.next = self.grid.at_or_before(now + DISCOVERY_BACKSTOP);
        }

        /// Record a refused launch in the pass that just ran: schedule
        /// the bounded retry (budget permitting); exhaustion waits for
        /// the backstop/event deadline set by `begin_pass`.
        fn note_refused(&mut self, now: Instant) {
            if self.retries_left > 0 {
                self.retries_left -= 1;
                self.retry_pending = true;
                self.next = now + DISCOVERY_RETRY_INTERVAL;
            }
        }
    }

    /// Main-loop body gate over explicit inputs (pure, testable): the
    /// conditional [`RecoveryCadence`] deadline (armed only while
    /// [`recovery_pending`] holds) is the recovery backstop, but a pending
    /// display/Space notification, a staged effect completion, a
    /// published engine claim, a session/foreground notification turn, a
    /// discovery wake, or a polled indicator click (each stashed
    /// before the gate, so a take never loses it) runs the body early —
    /// topology, the send/select completion polls, and the claim drain
    /// settle on the event instead of the next recovery tick. An early
    /// event run never moves the armed recovery deadline.
    ///
    /// Scheduling truth: the settle/claim/notification flags are plain
    /// takes checked every iteration, and the idle park behind this gate
    /// is an immediate host runloop wake (self-pipe source: the
    /// publisher's poke returns the park on the event, while native
    /// sources keep servicing). No pump quantum stands between an event
    /// and its reconcile — a claim stored, a completion staged, or a
    /// notification delivered wakes the park directly.
    fn body_due(recovery_due: bool, event_pending: bool) -> bool {
        recovery_due || event_pending
    }

    /// Whether a terminal effect settlement requests one whole-owner
    /// reread (pure, testable): true on EVERY staged terminal - verified
    /// arrival, accepted-with-drift, unproven deadline, `Threw`, or proven
    /// refusal - never filtered by outcome. The caller bumps the existing
    /// shared invalidation generation
    /// ([`crate::runtime::RuntimeHandle::request_owner_reread`]), so every
    /// per-app tile owner rereads once on its next pass even when the
    /// snapshot revision is unchanged (the `arrival` trigger covers any
    /// unchanged-revision bump; the backstop recovers silence). Never a
    /// native retry, never a guessed completion: the terminal stands as
    /// staged and only the owners' next read is requested.
    fn terminal_settlement_requests_reread(had_terminal: bool) -> bool {
        had_terminal
    }

    /// Whether a terminal settlement re-arms one early cadence body
    /// (pure, testable): exactly one extra body on the next iteration,
    /// once (a body with no new terminal clears it again). Reason: the
    /// post-terminal native topology re-read plus the creation-receipt
    /// observe plus the reread-bump propagation must not wait out the
    /// 250 ms cadence when the pre-poll snapshot in this body predates the
    /// settlement. Not a timer, not a settle delay: a bounded one-shot flag
    /// with the single reason `post-terminal-reread`. Pending creation
    /// receipts need no duplicate timer: they already complete on the next
    /// good snapshot's observe (this re-armed body, else the next 250 ms
    /// backstop tick), never held indefinitely.
    fn post_terminal_early_body_due(had_terminal: bool) -> bool {
        had_terminal
    }

    /// Current visible work areas in CG top-left points for the native
    /// zoom veto (one entry per display with converted geometry).
    fn visibles_of(
        snapshot: &crate::topology::TopologySnapshot,
    ) -> Vec<tiler_core::visual::VisualRect> {
        snapshot
            .displays
            .iter()
            .filter_map(|d| d.visible)
            .map(|r| tiler_core::visual::VisualRect {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            })
            .collect()
    }

    /// Current full display bounds in CG top-left points for the
    /// borderless full-display fence (one entry per display with
    /// converted geometry - never work areas).
    fn displays_of(
        snapshot: &crate::topology::TopologySnapshot,
    ) -> Vec<tiler_core::visual::VisualRect> {
        snapshot
            .displays
            .iter()
            .filter_map(|d| d.cg_bounds)
            .map(|r| tiler_core::visual::VisualRect {
                x: r.x,
                y: r.y,
                w: r.w,
                h: r.h,
            })
            .collect()
    }

    /// Engine-placement truth for one window: true only when the core's
    /// latest plan geometry names exactly `(pid, wid)`. Pure over the
    /// runtime's last desired snapshot (window IDs round-trip through
    /// `window_id`/`parse_window_id`); a `ToggleFloat`-floated window
    /// drops out of plan truth on the next plan and reads unplaced, so
    /// the zoom heuristic applies to it. Unknown reads false (safe
    /// direction: a ring may hide, never wrongly show).
    fn engine_places(desired: &[crate::runtime_types::DesiredFrame], pid: u32, wid: u32) -> bool {
        desired
            .iter()
            .any(|frame| crate::runtime_types::parse_window_id(&frame.window) == Some((pid, wid)))
    }

    /// Active-border tick: join the frontmost PID's owner-published facts
    /// with the live session verdict, the product scope gate, the current
    /// user Spaces plus topology revision, the last applied reply
    /// presentation, the fresh native frame plus display geometry, and the
    /// system accent - then drive the one main-thread carrier. Core shapes
    /// decide bounds; freshness/lifetime/session joins plus fresh native
    /// safety vetoes (classifier exclusions, zoom approximation,
    /// full-display fence) revalidate fresh state before painting: the
    /// ingress now names maximized/hidden/shell from retained truth, and
    /// the vetoes stay as last-moment fresh-read fences (a stale report
    /// frame never paints over a changed native state). Cloaked and the
    /// session lock stay renderer-side (no roster fact, main-thread only).
    /// `engine_placed` still
    /// reports the tick's placement join on show/update lines (live
    /// placement-truth diagnosis, never a gate on its own: the zoom veto
    /// consults it). `snapshot` is the last good topology read (`None`
    /// hides: no flip height, no work areas, no display bounds).
    #[allow(clippy::too_many_arguments)]
    fn border_tick_once(
        selection: &crate::dev_selection::TileScope,
        border_store: &crate::border_runtime::BorderFactsStore,
        topology_store: &crate::input_eligibility::TopologyContextStore,
        controller: &mut crate::border_runtime::BorderController,
        guard: &mut BorderCarrierGuard,
        options: &crate::active_border::ActiveBorderOptions,
        snapshot: Option<&crate::topology::TopologySnapshot>,
        handle: &crate::runtime::RuntimeHandle,
    ) {
        let frontmost = crate::ffi::frontmost_app();
        let (context_currents, context_revision) = topology_store.context();
        let accent = crate::ffi::border_system_accent();
        let record = frontmost.as_ref().and_then(|(pid, _)| {
            if *pid > 1 {
                border_store.snapshot_for(*pid as u32)
            } else {
                None
            }
        });
        // Engine-placement join over the latest plan truth (never AX, never
        // the classifier): diagnostic only, never a visibility gate.
        let engine_placed = match frontmost.as_ref() {
            Some((pid, _)) if *pid > 1 => record
                .as_ref()
                .and_then(|record| record.focused_wid)
                .is_some_and(|wid| {
                    engine_places(&handle.last_desired_geometry(), *pid as u32, wid)
                }),
            _ => false,
        };
        let presentation = handle.last_presentation();
        // Fresh native frame in CG top-left points for the zoom and
        // full-display vetoes (publisher-side read, never AX on this path).
        let native_frame_cg = record
            .as_ref()
            .and_then(|record| record.window.as_ref())
            .map(|window| tiler_core::visual::VisualRect {
                x: window.frame.x,
                y: window.frame.y,
                w: window.frame.w,
                h: window.frame.h,
            })
            .unwrap_or(tiler_core::visual::VisualRect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            });
        let input = crate::border_runtime::BorderReplyTick {
            enabled: options.enabled,
            style: options.style,
            accent,
            session_unlocked: matches!(
                crate::ffi::session_state().lock,
                crate::ffi::SessionLock::Unlocked
            ),
            frontmost_pid: frontmost
                .as_ref()
                .filter(|(pid, _)| *pid > 1)
                .map(|(pid, _)| *pid as u32),
            frontmost_bundle: frontmost.as_ref().map(|(_, bundle)| bundle.clone()),
            scope_allowed: frontmost
                .as_ref()
                .is_some_and(|(_, bundle)| selection.allows_effect(Some(bundle))),
            record,
            context_currents,
            context_revision,
            engine_placed,
            native_frame_cg,
            visibles: snapshot.map(visibles_of).unwrap_or_default(),
            full_displays: snapshot.map(displays_of).unwrap_or_default(),
            primary_h: snapshot
                .and_then(|s| crate::border_runtime::snapshot_primary_height(&s.displays)),
            now_ms: border_store.now_ms(),
            presentation: &presentation,
        };
        let effect = controller.tick_reply(&input);
        // Change-only submit attribution under the latest publication
        // (coalesced, never causal per-action render proof): steady-state
        // `None` ticks drive nothing and emit nothing.
        if effect != crate::border_runtime::BorderEffect::None {
            let submit_clock = crate::stage_timing::PhaseClock::start();
            guard.drive(controller, effect, accent, engine_placed);
            handle.note_border_submit(submit_clock.elapsed());
        } else {
            guard.drive(controller, effect, accent, engine_placed);
        }
    }

    pub(super) fn run(request: TileRequest) -> Result<String, (i32, String)> {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

        let mtm = MainThreadMarker::new()
            .ok_or_else(|| (2, "tile must run on the main thread".to_owned()))?;
        // Host event-driven main wake + controller-notification guard,
        // installed BEFORE the first session read: subscription precedes
        // the lock pre-check below, so a lock landing between subscribe
        // and read is retained in the sticky hint and fails admission
        // closed even while the session dictionary still lags. The wake
        // (self-pipe runloop source) stays the transport; the sticky
        // notification state is the truth. Both live until the end of
        // this function — owners join and the runtime shuts down before
        // they drop, so no signal races teardown.
        let main_wake = crate::ffi::MainRunloopWake::install()
            .map_err(|reason| (1, format!("main wake refused: {reason}")))?;
        let wake_signal = main_wake.signal_handle();
        let (_controller_guard, controller_state) =
            crate::ffi::install_controller_notification_guard(&wake_signal)
                .map_err(|reason| (1, format!("controller guard refused: {reason}")))?;
        // Keyboard-layout translation (product tap only): install the
        // distributed observer on the SAME main wake BEFORE the initial
        // TIS read below, so a change landing between subscribe and read
        // is retained in the sticky mark and re-read on the loop. The
        // callback only marks + pokes this wake; reads stay on this
        // thread, only on the initial read and taken marks.
        let keyboard_layout_state = if matches!(request.input, TileInput::Tap) {
            Some(crate::ffi::KeyboardLayoutChangeState::with_wake(
                wake_signal.clone(),
            ))
        } else {
            None
        };
        let _keyboard_layout_guard: Option<crate::ffi::KeyboardLayoutChangeGuard> =
            match &keyboard_layout_state {
                Some(state) => Some(
                    crate::ffi::install_keyboard_layout_change_guard(state).map_err(|reason| {
                        (1, format!("keyboard-layout guard refused: {reason}"))
                    })?,
                ),
                None => None,
            };
        // Lock pre-check: the sticky hint tightens the actual session
        // verdict (never act without a readable unlocked desktop), then
        // the loginwindow heuristic.
        match crate::controller_notifications::session_admission(
            crate::ffi::session_state().lock,
            controller_state.session_hint(),
        ) {
            crate::ffi::SessionLock::Unlocked => {}
            crate::ffi::SessionLock::Locked => {
                let mut outcome = TileOutcome::refused(&request, "locked at start".to_owned());
                outcome.lock_stops = 1;
                return Err((1, serde_json::to_string(&outcome).unwrap_or_default()));
            }
            crate::ffi::SessionLock::Unknown => {
                return Err((
                    1,
                    serde_json::to_string(&TileOutcome::refused(
                        &request,
                        "session unreadable at start (unknown lock state)".to_owned(),
                    ))
                    .unwrap_or_default(),
                ));
            }
        }
        match crate::ffi::frontmost_app() {
            Some((_, bundle)) if crate::focus::is_loginwindow_bundle(&bundle) => {
                let mut outcome = TileOutcome::refused(&request, "locked at start".to_owned());
                outcome.lock_stops = 1;
                return Err((1, serde_json::to_string(&outcome).unwrap_or_default()));
            }
            None => {
                return Err((
                    1,
                    serde_json::to_string(&TileOutcome::refused(
                        &request,
                        "session unreadable at start (unknown lock state)".to_owned(),
                    ))
                    .unwrap_or_default(),
                ));
            }
            Some(_) => {}
        }
        // Exact-run directory (foreground graceful lifecycle): it must
        // exist when passed - the launcher always creates it, so a missing
        // directory is a usage error, never a silent stdout-only run.
        if let Some(dir) = &request.run_dir
            && !dir.is_empty()
            && !std::path::Path::new(dir).is_dir()
        {
            return Err((2, format!("tile: --run-dir is not a directory: '{dir}'")));
        }
        // Accessory, no activation UI: `finishLaunching` publishes the
        // app without entering `run`; the bounded manual pump below keeps
        // lifetime control. Never steals focus, never opens windows.
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();

        let selection = request.selection();
        // Effective chord set under the selected preset: Authentic arms the
        // whole product catalogue (basic plus the 19 armed selects plus
        // the 10 armed send-follows),
        // Compatible leaves known conflicting chords to macOS (unarmed,
        // passing through natively - under the Ctrl role that is the 4
        // unshifted arrow basics plus the 10 numbered selects, the latter
        // still switching Spaces natively via Switch to Desktop N).
        let mut catalogue =
            effective_bindings(request.preset, request.modifier, &product_catalogue());
        // Diagnostic-only stay injection: exactly one numbered stay chord
        // appended to the same effective table the tap tunes and the config
        // validates (duplicate-free proven in `TileRequest::validate`; the
        // `RuntimeConfig` validator below re-checks). No product/default
        // binding change.
        if let Some(index) = request.diag_stay {
            let binding = diag_stay_binding(index)
                .ok_or((2, "tile: --diag-stay-index must be 1 or 2".to_owned()))?;
            let want = crate::workspace_input::effective_flags_for(request.modifier, &binding);
            if catalogue.iter().any(|existing| {
                existing.key_code == binding.key_code
                    && crate::workspace_input::effective_flags_for(request.modifier, existing)
                        == want
            }) {
                return Err((
                    2,
                    "tile: --diag-stay-index chord collides with the effective catalogue"
                        .to_owned(),
                ));
            }
            catalogue.push(binding);
        }
        let active_chords = catalogue.len();
        // Shared typed topology context: the main loop publishes the
        // current user Spaces plus the topology revision from each good
        // snapshot; the input owner consults only the known flag (no AX
        // crosses threads) and the border/drag turns consult currents and
        // revision. Built here before `Runtime::start` and shared with the
        // input factory — no new threads, no new channels.
        let topology_store = Arc::new(crate::input_eligibility::TopologyContextStore::new());
        // Border facts ride the same publisher shape: each per-app AX
        // owner publishes its focused-window facts from already-read
        // snapshots; the main loop below joins the frontmost record with
        // the live verdict and drives one carrier (no AX on this thread).
        let border_store = Arc::new(crate::border_runtime::BorderFactsStore::new());
        let mut border_controller = crate::border_runtime::BorderController::new();
        let mut border_carrier = BorderCarrierGuard::new(mtm);
        // Menu-bar workspace indicator (startup mode): one native status
        // item driven change-only from the cached projection, fed by the
        // cadence snapshot plus engine observation counts (no polling of
        // its own). Clicks drain through the guarded engine lane.
        let mut indicator = IndicatorGuard::new(mtm, request.indicator);
        // Exact-run stop, menu-tracking leg: the same file the main-loop
        // poll reads, bound to the status item's mirror-menu presentation
        // (AppKit tracks that menu in a nested event-tracking run loop,
        // where this loop cannot poll it).
        indicator.set_stop_file(run_stop_file(&request.run_dir));
        // Diagnostic-only trailing-click injection state (single-shot per
        // run: exactly one rendered trailing binding loops back, then the
        // normal drain fences it fresh).
        let mut diag_trailing_injected = false;
        // Only a still-latest unissued completion can give this descriptor
        // back to the coherent report path for rebinding.
        let mut select_inflight_claim = None;
        // Drag-preview Escape watch (tap route with the startup switch
        // on only): the keyboard tap forwards otherwise-unmatched Escape
        // edges unsuppressed on this channel while the arm lives, so the
        // client still receives the key and the drag session observes the
        // cancel edge. The coalesced pending flag survives a full channel
        // (the drag turn drains it alongside the channel); the dropped
        // counter evidences any channel loss. Owned here (created before
        // the factory so the builder can wire it); drained by the drag
        // turn below.
        let drag_escape_armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let drag_escape_pending = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let drag_escape_dropped = Arc::new(std::sync::atomic::AtomicU32::new(0));
        // Drag-preview Escape wiring exists only while the live acceptance
        // gate is open. While parked (`live-acceptance-pending`) no drag
        // Escape wiring is created at all, and the arm below parks without
        // installing any mouse tap - regardless of drag_preview
        // enabled/color settings.
        let (drag_escape_tx, drag_escape_rx) = if matches!(request.input, TileInput::Tap)
            && request.drag.enabled
            && crate::drag_session::DRAG_LIVE_ACCEPTED
        {
            let (tx, rx) = std::sync::mpsc::sync_channel::<crate::ffi::TapHit>(16);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        // Exactly one input route arms per run; no auto fallback. Scoped
        // sources start denied until live session/foreground/scope/topology
        // facts attest (no global interception while out of scope).
        enum InputGuard {
            Tap(Arc<TapTileFactory>),
            Off(Arc<OffTileFactory>),
        }
        let input: InputGuard = match request.input {
            TileInput::Tap => InputGuard::Tap(Arc::new(
                TapTileFactory::new(request.modifier, catalogue.clone())
                    .map(|f| {
                        let wired = f
                            .with_scope(selection.clone())
                            .with_topology_store(Arc::clone(&topology_store))
                            .with_session_notifications()
                            .with_refusal_wake(wake_signal.clone());
                        match &drag_escape_tx {
                            Some(tx) => wired.with_drag_escape_watch(
                                Arc::clone(&drag_escape_armed),
                                Arc::clone(&drag_escape_pending),
                                tx.clone(),
                                Arc::clone(&drag_escape_dropped),
                            ),
                            None => wired,
                        }
                    })
                    .map_err(|reason| (2, reason))?,
            )),
            TileInput::Off => InputGuard::Off(Arc::new(OffTileFactory)),
        };
        let input_factory: Arc<dyn InputSourceFactory> = match &input {
            InputGuard::Tap(factory) => Arc::clone(factory) as Arc<dyn InputSourceFactory>,
            InputGuard::Off(factory) => Arc::clone(factory) as Arc<dyn InputSourceFactory>,
        };
        let tap_session = match &input {
            InputGuard::Tap(factory) => factory.session_notifier(),
            InputGuard::Off(_) => None,
        };
        // Initial keyboard-layout read (main thread, after the observer
        // install above; pre-read marks are consumed here because this
        // read already observes the latest layout). Published before
        // the runtime starts, so the tap's first guard compiles against
        // the active layout.
        if let (Some(state), InputGuard::Tap(factory)) = (&keyboard_layout_state, &input) {
            let _ = state.take_changed();
            refresh_keyboard_layout(mtm, factory);
        }
        // Development-only fixture gate (adapter boundary, default
        // disabled): validated before the runtime starts, never by a later
        // mutable control.
        let fixture_gate = crate::fixture_gate::validate_fixture_gate(
            &request.scopes,
            request.unscoped,
            &request.run_dir,
            &request.fixture_owned_spaces,
            request.fixture_starting_space,
        )
        .map_err(|reason| (2, reason))?;
        // Fixture-gated oracle evidence only: the exact numbered select
        // ordinals in the running tap table, formatted before `catalogue`
        // moves into the runtime config. The validated owned gate is the
        // sole condition, so ordinary product runs never emit this line;
        // emission waits for the post-runtime dispatch-ready boundary
        // below. Semantic ordinals and the actual build constant only - no
        // keycodes or flags.
        let fixture_select_readiness = fixture_gate.as_ref().map(|_| {
            crate::workspace_select::format_fixture_select_readiness_line(
                request.preset,
                request.modifier,
                &catalogue,
                crate::world_connection::DETACHED_FULLSCREEN_VIEW,
            )
        });
        let config = RuntimeConfig {
            topology_mode: TopologyMode::Native,
            // Scoped runs carry the explicit allowlist; unscoped runs
            // enforce ordinary-app selection in the factories/discovery
            // instead (an empty allowlist disables scope enforcement, which
            // is exactly the unscoped product rule).
            allowed_bundles: if request.unscoped {
                Vec::new()
            } else {
                request.scopes.clone()
            },
            modifier: request.modifier,
            tile_bindings: Some(catalogue),
            core_settings: request.core_settings.clone(),
            // The product run owns the real per-user durable intent store;
            // every other config literal inherits the Disabled default.
            intent_store: IntentStoreMode::Default,
            ..RuntimeConfig::default()
        };
        config.validate().map_err(|reason| (2, reason))?;
        // Arm before any runtime/input effects. Bounded runs keep their
        // absolute hard lifetime; unbounded runs only get a hard deadline
        // after the owned stop request. Both wake the main loop on stop.
        let unbounded = request.is_unbounded();
        let lifetime = (!unbounded).then(|| {
            watchdog_limit(
                config.startup_ready_timeout,
                request.seconds,
                SHUTDOWN_BOUND,
                WATCHDOG_GRACE,
            )
        });
        let stop_file = run_stop_file(&request.run_dir);
        let mut watchdog = if let Some(stop_file) = stop_file {
            let wake = wake_signal.clone();
            Some(
                Watchdog::arm_with_stop(
                    lifetime,
                    Some(stop_file),
                    unbounded.then(|| stop_limit(SHUTDOWN_BOUND, STOP_WATCHDOG_GRACE)),
                    Some(Arc::new(move || wake.signal())),
                )
                .map_err(|reason| (1, reason))?,
            )
        } else {
            lifetime
                .map(Watchdog::arm)
                .transpose()
                .map_err(|reason| (1, reason))?
        };
        // Started marker for the fixture harness: exact tiler PID plus a
        // per-run ID on stdout BEFORE any runtime/input effect, so an
        // independent controller can bind (pid + start/exe) and address
        // exactly this process for the forced-kill leg. No user content:
        // IDs only. A nonce failure never fails the run (falls back to a
        // pid-anchored ID); the PID itself is the identity, the run ID only
        // disambiguates relaunches in one harness log.
        //
        // Exact-run lifecycle: when the launcher passed `--run-dir`, the
        // run ID is the launcher's per-run nonce from `<dir>/run-id`
        // (binding this output to that exact run); otherwise a fresh nonce
        // is minted as before.
        {
            let runid = request
                .run_dir
                .as_ref()
                .and_then(|dir| {
                    std::fs::read_to_string(std::path::Path::new(dir).join("run-id"))
                        .ok()
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| {
                    crate::probe_target::mint_nonce().unwrap_or_else(|_| {
                        format!("run-{}-{}", std::process::id(), request.seconds)
                    })
                });
            println!(
                "{}",
                serde_json::json!({
                    "tilestarted": true,
                    "pid": std::process::id(),
                    "runid": runid,
                    "mode": mode_str(request.unscoped),
                    "unbounded": unbounded,
                })
            );
            use std::io::Write as _;
            let _ = std::io::stdout().flush();
        }
        // A stop published before startup still stops exactly this run
        // (before any input/AX effect): no runtime starts, the stopped
        // outcome publishes like any other terminal state.
        if watchdog.as_ref().is_some_and(Watchdog::stop_requested) {
            let mut outcome = TileOutcome::refused(&request, "stop requested".to_owned());
            outcome.outcome = "stopped".to_owned();
            outcome.shutdown_outcome = "not-started".to_owned();
            outcome.shutdown_clean = true;
            let body = serde_json::to_string(&outcome).map_err(|e| (1, e.to_string()))?;
            super::write_run_outcome(&request.run_dir, &body);
            return Err((1, body));
        }
        // Production-only identity-refusal observer: the factory records
        // and emits each actual per-worker binding refusal (bounded token,
        // numeric PID) as it happens; the terminal report snapshots the
        // tally once after shutdown.
        let identity_refusal_tally = Arc::new(IdentityRefusalTally::new());
        let ax_factory = Arc::new(
            if request.unscoped {
                ScopedAxFactory::unscoped(request.excluded.clone())
            } else {
                ScopedAxFactory::new(request.scope())
            }
            .map(|f| {
                f.with_border_store(Arc::clone(&border_store))
                    .with_identity_refusal_tally(Arc::clone(&identity_refusal_tally))
            })
            .map_err(|reason| (2, reason))?,
        );
        if let Some(tap_session) = &tap_session {
            tap_session.publish(controller_state.session_hint());
        }
        let handle = Runtime::start(config, ax_factory, input_factory).map_err(|failure| {
            (
                1,
                serde_json::to_string(&TileOutcome::refused(
                    &request,
                    format!("runtime start refused: {}", failure.error()),
                ))
                .unwrap_or_default(),
            )
        })?;
        // Host event-driven main wake (installed at the top of `run`,
        // before the first session read): engine claim stores,
        // effect-owner terminal finishes, owner exits, the
        // display/Space observer below, and every controller
        // notification poke it, so the main park returns on the event
        // instead of a tick. The sticky flags stay the work truth; the
        // wake (plus its generation) only shortens the wait.
        handle.publish_main_wake(wake_signal.clone());
        // Display/Space-change observer (events trigger resnapshot;
        // the wake poke above returns a parked main thread immediately —
        // the sticky flag stays the resnapshot truth).
        let (guard, display_flag) = crate::ffi::install_display_change_guard(&wake_signal)
            .map_err(|reason| (1, format!("display guard refused: {reason}")))?;
        // The guard owns the active-Space observer for the run lifetime;
        // its shared wake settles off-main Dock-swipe selects event-driven.
        handle.publish_select_wake(guard.select_wake());
        // Meta+left drag-preview arm (tap route with the startup switch
        // on only): session plus filled carrier plus the mouse-tap owner
        // thread. A spawn denial parks the arm with its reason (keyboard
        // tiling continues); the tap thread's own creation denial lands
        // in its refusal slot and parks at shutdown with the same shape.
        let mut drag_parked = crate::drag_session::DragRunState::parked_reason(
            request.drag.enabled,
            matches!(request.input, TileInput::Tap),
        );
        let mut drag_state: Option<crate::drag_session::DragRunState> =
            match (drag_parked.is_none(), drag_escape_rx) {
                (true, Some(escape_rx)) => {
                    match crate::drag_session::DragRunState::arm(
                        request.drag,
                        request.modifier,
                        mtm,
                        &drag_escape_armed,
                        &drag_escape_pending,
                        escape_rx,
                    ) {
                        Ok(state) => Some(state),
                        Err(reason) => {
                            drag_parked = Some(reason);
                            None
                        }
                    }
                }
                _ => None,
            };
        // Dispatch-ready boundary: the runtime (engine plus input-tap
        // owner) started, the display observer installed, and the drag arm
        // resolved (armed, or parked with its reason above). Only now may a
        // live operator gate dispatch on this line instead of sleeping. One
        // static line while the run lives; streams live under `--stream`.
        eprintln!(
            "{}",
            crate::workspace_send::format_send_readiness_line(
                request.input.as_str(),
                request.preset.as_str(),
                request.scopes.len(),
                crate::workspace_send::send_armed_chords(
                    matches!(request.input, TileInput::Tap),
                    active_chords,
                ),
            )
        );
        // Fixture-gated oracle evidence only: publish the exact numbered
        // select ordinals in the running tap table at the same
        // post-runtime dispatch-ready boundary. No SIDs or user content.
        if let Some(line) = &fixture_select_readiness {
            eprintln!("{line}");
        }
        let mut poll = TopologyPoll::new();
        let mut tracked: BTreeMap<u32, TrackedApp> = BTreeMap::new();
        // The core owns product select history and targeting; the
        // serialized Dock-swipe selection owner holds only trailing
        // creation proofs (adopted on verified append for the whole run
        // lifetime - never persisted, never guessed). The main thread
        // submits claims nonblocking and polls completions nonblocking;
        // it never waits and never touches core state directly, so no
        // concurrent send/select effect can race it.
        let mut select_controller = crate::select_owner::SelectController::new();
        // Async live-send controller: the main-thread side of the dedicated
        // managed-send effect owner (spawned lazily on the first submit, so
        // runs that never send never spawn it). Submissions and completion
        // polls below are nonblocking; the effect runs off the engine and
        // AppKit. Numbered send-follow 1..9 is armed.
        let mut send_controller = crate::workspace_send::LiveSendController::new();
        // Development-only fixture-owned Space gate (adapter boundary,
        // default disabled): validated before the runtime started (exact
        // fixture scope, never unscoped, explicit harness run directory).
        // Stored in the adapter request plus both controllers (never
        // core); the send factories below apply the same gate to their
        // backends. Absent leaves the normal product unchanged.
        select_controller.set_fixture_gate(fixture_gate.clone());
        send_controller.set_fixture_gate(fixture_gate.clone());
        // Install the host wake on both effect owners now that they exist:
        // terminal finishes and owner exits poke the parked main thread.
        // Order never loses a poke (flag-set then signal; the main loop
        // takes flags before its first park).
        select_controller.set_wake(wake_signal.clone());
        let select_main =
            crate::select_main_request::SelectMainRequestChannel::new(wake_signal.clone());
        select_controller.set_main_requests(select_main.clone());
        send_controller.set_wake(wake_signal.clone());
        // Bounded pointer/hover observer (`phase1-cursor`): the only thread
        // that performs AX hit tests on a cadence (the main thread stays
        // AppKit-only; the engine thread does no AX). Spawned after the last
        // fallible setup; a spawn denial merely leaves hover unsampled
        // (tiling and focus are unaffected) and is reported once. The
        // observer is stopped and joined before engine shutdown below, so no
        // sample races teardown.
        let mut cursor_observer = match crate::cursor_observer::spawn(handle.clone()) {
            Ok(observer) => Some(observer),
            Err(reason) => {
                eprintln!("tiler-macos: cursor observer not started: {reason}");
                None
            }
        };
        // Bounded runs end at the soft deadline (the watchdog above is the
        // hard lifetime); unbounded product runs loop until owner exit or
        // exact-PID stop.
        let deadline = if unbounded {
            None
        } else {
            Some(Instant::now() + Duration::from_secs(request.seconds))
        };
        // Shared process grid, created once for recovery + discovery
        // (event bodies never reset the armed recovery deadline).
        let grid = HostRecoveryGrid::process(Instant::now());
        let mut recovery = RecoveryCadence::new(grid);
        let mut discovery_schedule = DiscoverySchedule::new(grid, Instant::now());
        // Discovery stays pending while a host gate prevents admission.
        let mut discovery_pending = false;
        // Indicator clicks polled off the channel at the loop top (the
        // guard stash is the drain truth; this is only the wake hint,
        // spent when a body runs).
        let mut indicator_clicks_pending = false;
        let mut last_heartbeat_at: Option<Instant> = None;
        // Stash active-Space notifications before the cadence gate. Screen
        // changes use independent trailing-edge and settlement deadlines.
        let mut display_pending = false;
        let mut display_refresh = DisplayRefresh::default();
        // Staged effect-completion wake stashed the same way: either
        // effect owner (select or send) stages its terminal completion
        // off-main, and the next flag take notices via the handoff flag
        // instead of waiting for the 250 ms tick. Same keep-on-skip rule:
        // a body skipped at the lock/secure gates keeps the wakeup.
        let mut effects_pending = false;
        let mut secure_was_active = false;
        let mut frontmost_was_unreadable = false;
        let mut topology_was_unreadable = false;
        // Published-claim wake stashed the same way: the engine stored an
        // actionable claim off-main, and the next flag take notices via the
        // shared slot flag instead of waiting for the 250 ms tick. Same
        // keep-on-skip rule: a body skipped at the lock/secure gates keeps
        // the wakeup. Consumed at the drain site below (the slot itself is
        // the truth there); a busy-deferred claim relies on the settle wake
        // or the backstop, never a retained stash loop.
        let mut claim_pending = false;
        // Last publisher-woken border-only join (fast path below throttles
        // against this; starts at loop entry so an early burst joins).
        let mut last_border_fast = Instant::now();
        let mut launched = 0u64;
        let mut launch_refused = 0u64;
        let mut terminated = 0u64;
        let mut topology_updates = 0u64;
        let mut topology_failures = 0u64;
        let mut display_events = 0u64;
        let mut lock_stops = 0u64;
        let mut secure_active_seen = 0u64;
        let mut early_refusal: Option<String> = None;
        // Last printed heartbeat: heartbeats are change-only (idle silence),
        // so this starts empty and the first stride tick always prints.
        let mut last_heartbeat: Option<HeartbeatState> = None;
        // Graceful exact-run stop: published by the launcher into this
        // run's directory, observed here, then the existing bounded
        // shutdown runs (never a signal kill).
        let mut stopped = false;
        // Last good topology read for the border tick (visible work areas
        // for the zoom heuristic, primary height for the AppKit flip).
        // Refreshed on every good read, not just on change.
        let mut last_snapshot: Option<TopologySnapshot> = None;

        // Trailing lifecycle owner: baselined on the preexisting native row
        // (never removed, even when proven empty). Exact-append SIDs this
        // runtime creates adopt on verified select effects; only owned SIDs
        // ever remove, and only when proven empty, inactive, above the
        // shared floor, with fresh native proof at bounded shutdown.
        let mut trailing_lifecycle = crate::workspace_select::TrailingLifecycle::default();
        // Initial snapshot before any discovery: scoped observations fence
        // without a published context, so publish first. A failed read
        // invalidates (clears the live cell and the stored snapshot alike)
        // so no stale revision keeps authorizing effects, and resets the
        // poll so the recovered snapshot republishes even when its revision
        // is identical to the pre-failure one.
        let topology_read_started = crate::runtime_types::next_causal_stamp();
        match snapshot_live() {
            Ok((snapshot, ns)) => {
                warn_select_scope(snapshot.separate_spaces);
                log_topology_visible_frames(&ns);
                refresh_snapshot_context(&mut poll, &topology_store, &snapshot, &|sid| {
                    crate::ffi::sls_space_type(sid).ok()
                });
                handle.publish_display_inputs(&snapshot);
                if let Ok(row) = crate::workspace_select::user_row_from_rows(&snapshot.rows, 0) {
                    trailing_lifecycle =
                        crate::workspace_select::TrailingLifecycle::new(&row.spaces);
                }
                last_snapshot = Some(snapshot.clone());
                handle.update_topology_read(snapshot, topology_read_started, &|sid| {
                    crate::ffi::sls_space_type(sid).ok()
                });
                topology_updates += 1;
            }
            Err(_) => {
                handle.invalidate_topology();
                topology_store.invalidate_context();
                poll = TopologyPoll::new();
                topology_failures += 1;
            }
        }

        while deadline.is_none_or(|d| Instant::now() < d) {
            // Event-driven host park: service application events plus
            // already-ready runloop sources (nonblocking, zero timeout:
            // display/Space notifications and the self-pipe wake source
            // stay serviced even across sustained active iterations that
            // never reach the idle park below — never a periodic pump,
            // never a timer), snapshot the wake generation, then take
            // every sticky flag. Publishers set their flag before
            // signalling and the park below rechecks the generation, so an
            // event landing anywhere in this sequence runs the cadence body
            // on the gate below — or wakes the idle park immediately.
            objc2::rc::autoreleasepool(|_| {
                crate::ffi::drain_app_events(&app);
                crate::ffi::pump_runloop_once(0);
            });
            let seen = wake_signal.generation();
            // Both producers publish sticky state before signaling, so
            // neither a session hold nor an idle park can delay shutdown.
            if let InputGuard::Tap(factory) = &input
                && let Some(reason) = factory.refusal()
            {
                early_refusal = Some(reason);
                break;
            }
            // Menu Quit: read the sticky latch beside the exact-run
            // watchdog stop, before this iteration's body polls or
            // drains any workspace/toggle pick - so Quit wins over
            // picks already queued, and takes this same stopped
            // cleanup. The pick lands during the menu's own event turn
            // (loop-top pump / idle park above, like indicator clicks),
            // so no new wake, poll timer, or timing is added.
            let quit_requested = indicator.poll_quit();
            if quit_requested || watchdog.as_ref().is_some_and(Watchdog::stop_observed) {
                stopped = true;
                break;
            }
            // Space changes wake immediately; screen changes schedule a
            // bounded follow-up without delaying the Space-select wake.
            if display_flag.take_changed() {
                display_pending = true;
            }
            let now = Instant::now();
            if display_flag.take_screen_changed() {
                display_refresh.notify(now);
                display_events += 1;
            }
            // Terminal effect completions stage off-main (select Dock-swipe
            // settlement, send forward/return effects, including ambiguous
            // `Threw` outcomes): notice them here so the cadence body below
            // reconciles on the event instead of the next 250 ms tick.
            // Two flag takes per iteration (the polls themselves clear the
            // flags when they take, so steady state stays quiet). The wake
            // poke behind each stage returns a parked main thread on the
            // event (see `body_due`): settle-to-reconcile waits on the
            // signal, never a full cadence.
            let select_settled = select_controller.take_settled();
            let send_settled = send_controller.take_settled();
            if select_settled || send_settled {
                effects_pending = true;
            }
            // Engine-published claim: take the shared slot wake every
            // iteration so the cadence body below drains on the event
            // instead of the next 250 ms tick. The take (not the slot read)
            // is what wakes: the slot itself stays the drain-site truth, so
            // a claim stored between this take and the drain still drains
            // there.
            if handle.take_select_claim_pending() {
                claim_pending = true;
            }
            // Recheck admission on a host turn and send that same turn
            // to the tap owner. Pass the current combined hold, not the
            // orderless set of notification kinds in the coalesced turn.
            let host_turn = controller_state.take_host_gate();
            if controller_state.take_select_session_boundary() {
                // The hold may already have cleared if two notifications
                // coalesced. Old work must still be discarded before any
                // main-thread dispatch can service it.
                handle.discard_select_pending();
                select_controller.cancel();
                indicator.discard_clicks();
                claim_pending = false;
            }
            if host_turn && let Some(tap_session) = &tap_session {
                tap_session.publish(controller_state.session_hint());
            }
            // The selection owner publishes before signaling the host
            // wake. Consume at most one request before normal cadence or
            // idle park, even when no tiling work is due. A host hold
            // suppresses that one pending ticket instead of servicing it
            // later - per-ticket only: availability stays open, so a
            // transient refusal cannot wedge the channel across the idle
            // park below (the next publication re-wakes this loop and is
            // gated fresh). The locked/unknown/loginwindow parks below
            // own the global held pause/resume pair.
            if select_main.has_pending() {
                // A finite soft deadline that elapsed mid-iteration
                // ends the live loop here instead of suppressing the
                // pending ticket: the shutdown drain below opens
                // cleanup-only mode, which refuses a normal ticket
                // never-called while a pending cleanup ticket
                // (readback/close of an already-issued effect) stays
                // pending for host-gated drain service capped at the
                // drain deadline - before trailing cleanup and
                // teardown, with no new normal effect granted.
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    break;
                }
                // AppKit reads/effects (host check and dispatch) drain
                // their autoreleased objects per ticket, never across
                // the parks below.
                objc2::rc::autoreleasepool(|_| {
                    if select_main_host_open(controller_state.session_hint()) {
                        let _ = select_main
                            .service(|kind| crate::select_main_context::dispatch(mtm, kind));
                    } else {
                        select_main.suppress_pending();
                    }
                });
            }
            // All synchronous main work between service opportunities
            // runs inside the cadence guard: begun here, right after the
            // service point, it notes the exact interval at each park
            // entry or drop, so no top-of-loop work escapes attribution
            // and no idle/lock park is ever billed to a body.
            let mut cadence_guard =
                crate::select_main_request::CadenceBodyGuard::begin(&select_main);
            // Keyboard-layout change: the observer marked sticky state
            // before signalling this wake (generation already snapshotted
            // above); take the mark and re-read only on a take, then the
            // tap owner swaps specs in one turn off the same wake lane.
            if let (Some(state), InputGuard::Tap(factory)) = (&keyboard_layout_state, &input)
                && state.take_changed()
            {
                objc2::rc::autoreleasepool(|_| refresh_keyboard_layout(mtm, factory));
            }
            if controller_state.take_discovery() {
                discovery_pending = true;
            }
            // Indicator clicks: poll the channel into the guard stash so
            // a click wakes this body on the event (the stash stays the
            // drain truth; the hint is spent when the body runs).
            if indicator.poll_pending_clicks() {
                indicator_clicks_pending = true;
            }
            // Border-only fast path: a publisher publish/invalidation sets
            // the wakeup flag, and this re-runs ONLY the border join (no
            // topology, no tiling, no AX) - throttled so AX-frequency
            // publishes never spin the join. Idle runs never set the flag
            // (unchanged snapshots don't republish), so this costs two
            // atomic loads per iteration. The take happens only on a joining
            // tick, so a throttled burst keeps its wakeup; the periodic
            // body below stays the backstop (slow polls, heartbeats,
            // stop file). The sticky session hint skips this lane
            // entirely: after a lock notification the session
            // dictionary may still lag unlocked, and this lane precedes
            // the admission gate — it must never join/drive from a
            // stale unlocked read (the tick below re-derives after the
            // fresh gate instead).
            if controller_state.session_hint()
                != Some(crate::controller_notifications::SessionHint::Inactive)
                && border_fast_due(
                    request.border.enabled,
                    border_store.is_dirty(),
                    last_border_fast.elapsed(),
                )
                && border_store.take_dirty()
            {
                last_border_fast = Instant::now();
                border_tick_once(
                    &selection,
                    &border_store,
                    &topology_store,
                    &mut border_controller,
                    &mut border_carrier,
                    &request.border,
                    last_snapshot.as_ref(),
                    &handle,
                );
            }
            // Conditional recovery arming at the loop top, in-memory
            // only. Receipt mutex probes short-circuit when a cheaper
            // reason already arms the cadence.
            let presentation_consumer = request.border.enabled || indicator.armed();
            let effects_inflight = select_controller.is_busy() || send_controller.is_busy();
            let reasons = RecoveryReasons {
                receipts: !presentation_consumer
                    && !effects_inflight
                    && (select_controller.has_pending_creation_receipts()
                        || send_controller.has_pending_creation_receipts()
                        || handle.has_creation_receipt_pending()
                        || handle.has_actuator_reconciliation_pending()),
                effects_inflight,
                presentation_consumer,
                topology_unavailable: last_snapshot.is_none() || !handle.has_display_inputs(),
            };
            if recovery_pending(reasons) {
                recovery.arm(now);
            } else {
                recovery.disarm();
            }
            let recovery_due = recovery.due(now);
            if body_due(
                recovery_due,
                display_pending
                    || display_refresh.due(now)
                    || effects_pending
                    || claim_pending
                    || host_turn
                    || discovery_pending
                    || discovery_schedule.due(now)
                    || indicator_clicks_pending,
            ) {
                if recovery_due {
                    recovery.fire(now);
                }
            } else {
                // Idle: park in the host runloop until a publisher signals
                // past `seen` or the nearest deadline elapses. The takes
                // above already stashed the guard flag (in
                // `display_pending`), the settle flags (in
                // `effects_pending`), the claim flag (in
                // `claim_pending`), the discovery turn, and the
                // indicator hint, so nothing is lost by waiting. Native
                // main-loop sources (display/Space notifications, app
                // events, controller notifications) keep servicing while
                // parked.
                // Nearest live deadline wins: discovery backstop, armed
                // recovery tick, display-refresh edge, finite-run limit.
                let mut park_deadline = discovery_schedule.deadline();
                if let Some(next) = recovery.deadline() {
                    park_deadline = park_deadline.min(next);
                }
                if let Some(next) = display_refresh.next {
                    park_deadline = park_deadline.min(next);
                }
                if let Some(limit) = deadline {
                    park_deadline = park_deadline.min(limit);
                }
                cadence_guard.park();
                main_wake.park_until(seen, park_deadline);
                continue;
            }
            // (The cadence guard above already covers this body.)
            // Consume the stashed notification at the topology site below
            // (after the lock/secure gates, which `continue` without
            // consuming): a concurrent flag set between the pre-gate take
            // and that poll joins via a second take, so no event is lost
            // either way.
            // The guard's click stash survives skipped drains; only
            // this hint is spent, so a held gate does not spin.
            indicator_clicks_pending = false;
            // Foreground verbosity: lifecycle/recovery lines always stream;
            // verbose adds a counter heartbeat, trace shortens it and adds
            // input forward/ignore counters. Static tokens plus numbers
            // only - never titles, bundles, or paths. Heartbeats are
            // change-only: an idle run prints once, then stays quiet until
            // a counter moves.
            if let Some(interval) = heartbeat_interval(request.log)
                && last_heartbeat_at.is_none_or(|last| now.duration_since(last) >= interval)
            {
                last_heartbeat_at = Some(now);
                if request.log == TileLogLevel::Trace {
                    let diagnostics = handle.diagnostics();
                    let state = HeartbeatState {
                        launched,
                        terminated,
                        topo_updates: topology_updates,
                        topo_failures: topology_failures,
                        lock_stops,
                        secure_seen: secure_active_seen,
                        input: Some((diagnostics.input_forwarded, diagnostics.input_ignored)),
                    };
                    if last_heartbeat.as_ref() != Some(&state) {
                        last_heartbeat = Some(state);
                        eprintln!(
                            "tiler-macos dev heartbeat mode={} launched={} terminated={} topo_updates={} topo_failures={} lock_stops={} secure_seen={} input_fwd={} input_ignored={}",
                            mode_str(request.unscoped),
                            launched,
                            terminated,
                            topology_updates,
                            topology_failures,
                            lock_stops,
                            secure_active_seen,
                            diagnostics.input_forwarded,
                            diagnostics.input_ignored,
                        );
                    }
                } else {
                    // Verbose prints four counters only: gate on exactly
                    // those, so an unprinted move (topology failure,
                    // secure-input sighting) never reprints identical text.
                    let state = HeartbeatState {
                        launched,
                        terminated,
                        topo_updates: topology_updates,
                        topo_failures: 0,
                        lock_stops,
                        secure_seen: 0,
                        input: None,
                    };
                    if last_heartbeat.as_ref() != Some(&state) {
                        last_heartbeat = Some(state);
                        eprintln!(
                            "tiler-macos dev heartbeat mode={} launched={} terminated={} topo_updates={} lock_stops={}",
                            mode_str(request.unscoped),
                            launched,
                            terminated,
                            topology_updates,
                            lock_stops,
                        );
                    }
                }
            }

            // Lock gate: the sticky notification hint tightens the actual
            // session verdict (fail-closed over a lagging dictionary),
            // plus the loginwindow heuristic. A locked session stops
            // effects (terminate every worker; interception already
            // released by the tap gate). An unreadable session holds
            // discovery without destroying. A session notification
            // returns `park_held` immediately, so the recheck below
            // lands on the event, with the held backstop behind it.
            match crate::controller_notifications::session_admission(
                crate::ffi::session_state().lock,
                controller_state.session_hint(),
            ) {
                crate::ffi::SessionLock::Unlocked => {}
                crate::ffi::SessionLock::Locked => {
                    lock_stops += 1;
                    // A locked session never dispatches a switch: drop any
                    // pending select without replay and cancel an inflight
                    // Dock-swipe select (its terminal completion settles
                    // honestly on a later tick; never replayed).
                    handle.discard_select_pending();
                    select_controller.cancel();
                    // A locked session never indicates either: remove the
                    // item and drop queued clicks (unlock refreshes below).
                    indicator.teardown();
                    indicator.discard_clicks();
                    // A locked session never decorates either: hide now
                    // (this branch skips the border tick below).
                    let effect = border_controller.reset();
                    border_carrier.drive(
                        &mut border_controller,
                        effect,
                        crate::ffi::border_system_accent(),
                        false,
                    );
                    // A locked session never drags either: cancel stale
                    // and hide the preview carrier (skips the turn below).
                    if let Some(drag) = drag_state.as_mut() {
                        crate::drag_session::park_drag_for_lock(drag);
                    }
                    for pid in tracked.keys().copied().collect::<Vec<_>>() {
                        handle.terminate_app(pid);
                        border_store.invalidate_pid(pid);
                        tracked.remove(&pid);
                        terminated += 1;
                    }
                    // Repopulate immediately on unlock: every tracked app
                    // was just terminated above, so the unlock event's
                    // body runs discovery at once instead of waiting
                    // out the backstop.
                    discovery_pending = true;
                    // Gate-held: wait event-driven (a display/claim/settle
                    // poke returns early; the backstop rechecks the gate).
                    // The synchronous body ends here, before the park.
                    cadence_guard.park();
                    park_held(&main_wake, seen, &select_main);
                    continue;
                }
                crate::ffi::SessionLock::Unknown => {
                    cadence_guard.park();
                    park_held(&main_wake, seen, &select_main);
                    continue;
                }
            }
            match crate::ffi::frontmost_app() {
                Some((_, bundle)) if crate::focus::is_loginwindow_bundle(&bundle) => {
                    lock_stops += 1;
                    // Lock-screen foreground: same refusal as a locked
                    // session (no switch under the lock screen, no replay).
                    handle.discard_select_pending();
                    select_controller.cancel();
                    // Same indicator teardown (this branch skips the tick
                    // below).
                    indicator.teardown();
                    indicator.discard_clicks();
                    // Same border hide (this branch skips the tick below).
                    let effect = border_controller.reset();
                    border_carrier.drive(
                        &mut border_controller,
                        effect,
                        crate::ffi::border_system_accent(),
                        false,
                    );
                    // Same drag park (this branch skips the turn below).
                    if let Some(drag) = drag_state.as_mut() {
                        crate::drag_session::park_drag_for_lock(drag);
                    }
                    for pid in tracked.keys().copied().collect::<Vec<_>>() {
                        handle.terminate_app(pid);
                        border_store.invalidate_pid(pid);
                        tracked.remove(&pid);
                        terminated += 1;
                    }
                    // Same immediate repopulation on unlock as the lock
                    // branch above (all tracked apps terminated there).
                    discovery_pending = true;
                    // Gate-held: wait event-driven (same backstop shape as
                    // the lock gate above). The synchronous body ends
                    // here, before the park.
                    cadence_guard.park();
                    park_held(&main_wake, seen, &select_main);
                    continue;
                }
                None => {
                    frontmost_was_unreadable = true;
                    cadence_guard.park();
                    park_held(&main_wake, seen, &select_main);
                    continue;
                }
                Some(_) => {}
            }
            let frontmost_recovered = std::mem::take(&mut frontmost_was_unreadable);
            // macOS offers no Secure Input transition notification. Detect
            // the falling edge on existing host/discovery turns; parking a
            // select does not arm a timer.
            let secure_active = crate::ffi::secure_input_known().unwrap_or(secure_was_active);
            let secure_cleared =
                std::mem::replace(&mut secure_was_active, secure_active) && !secure_active;
            if secure_active {
                secure_active_seen += 1;
                // Leave unissued selects queued while capture is active.
                handle.discard_select_pending_sends();
                select_controller.cancel();
                // Same for indicator clicks queued under capture.
                indicator.discard_clicks();
                select_main.suppress_pending();
            }

            // Keep the live topology poll and the display-input lane
            // separate: the latter publishes on a Space notification or
            // scheduled display refresh, plus startup/invalidated recovery.
            // Consume notifications here only after the session gates pass.
            let display_notified =
                std::mem::replace(&mut display_pending, false) || display_flag.take_changed();
            let now = Instant::now();
            if display_flag.take_screen_changed() {
                display_refresh.notify(now);
                display_events += 1;
            }
            let settled_display_refresh = display_refresh.take_due(now);
            if display_notified {
                display_events += 1;
            }
            let topology_read_started_ms = crate::input_eligibility::now_ms();
            let topology_read_started = crate::runtime_types::next_causal_stamp();
            let (topology_readable, topology_changed) = match snapshot_live() {
                Ok((snapshot, ns)) => {
                    let mode_changed = last_snapshot.as_ref().is_none_or(|previous| {
                        previous.separate_spaces != snapshot.separate_spaces
                    });
                    if display_publish_due(
                        display_notified || settled_display_refresh || mode_changed,
                        handle.has_display_inputs(),
                    ) {
                        handle.publish_display_inputs(&snapshot);
                    }
                    if mode_changed {
                        warn_select_scope(snapshot.separate_spaces);
                    }
                    let topology_changed = last_snapshot
                        .as_ref()
                        .is_none_or(|previous| previous.revision != snapshot.revision);
                    last_snapshot = Some(snapshot.clone());
                    // Trailing bookkeeping reads the row before the move below.
                    let trailing_row =
                        crate::workspace_select::user_row_from_rows(&snapshot.rows, 0).ok();
                    // Publish the snapshot that may supply pending creation
                    // after-images first, so the receipt can name the exact
                    // publication that proves its row. A publication begun
                    // after the completed read is causally later; the
                    // capture itself never implies order.
                    let changed =
                        refresh_snapshot_context(&mut poll, &topology_store, &snapshot, &|sid| {
                            crate::ffi::sls_space_type(sid).ok()
                        });
                    let publication = if changed {
                        log_topology_visible_frames(&ns);
                        let (_, published) =
                            handle.update_topology_read(snapshot, topology_read_started, &|sid| {
                                crate::ffi::sls_space_type(sid).ok()
                            });
                        topology_updates += 1;
                        // Trailing bookkeeping on a moved topology: forget
                        // owned SIDs that vanished from the native row
                        // (externally removed - never re-removed here, never
                        // replayed). No MC effects run mid-loop; actual
                        // removals wait for the bounded shutdown below.
                        if let Some(row) = trailing_row.as_ref() {
                            for sid in trailing_lifecycle.owned().to_vec() {
                                if !row.spaces.contains(&sid) {
                                    let _ = trailing_lifecycle.release_removed(sid);
                                    eprintln!(
                                        "tiler-macos dev trailing released-externally sid={} complete=true",
                                        sid,
                                    );
                                }
                            }
                        }
                        published
                    } else {
                        // A later read of unchanged topology can release a
                        // deferred receipt without rebuilding the context.
                        handle.refresh_publication_read(topology_read_started)
                    };
                    // Complete receipts against this row after publication:
                    // their supplied after-image is exactly the published
                    // native order, and the completed read is stamped before
                    // the report can reach the engine.
                    if let Some(row) = trailing_row.as_ref() {
                        let selects = select_controller
                            .observe_creation_receipts(row, topology_read_started_ms);
                        let sends = send_controller
                            .observe_trailing_creation_receipts(row, topology_read_started_ms);
                        if !selects.is_empty() || !sends.is_empty() {
                            let publication = publication.or_else(|| handle.native_publication());
                            for receipt in selects {
                                stage_select_creation(
                                    &handle,
                                    &receipt,
                                    receipt.witness_supplied(publication),
                                );
                            }
                            for receipt in sends {
                                handle.report_creation_attempt(
                                    &receipt.operation_id,
                                    &receipt.logical,
                                    &receipt.output.0,
                                    receipt.setter,
                                    &receipt.order_before,
                                    &receipt.order_after,
                                    receipt.created,
                                    receipt.attempt_ms,
                                    receipt.witness_supplied(publication),
                                );
                            }
                        }
                    }
                    // Indicator refresh (event-driven, change-only): the
                    // snapshot revision, engine observation counts, and an
                    // empty cache are the only rebuild triggers - never a
                    // blind per-cadence rebuild. Occupancy rides the
                    // engine's retained domains over the control lane
                    // (bounded round-trip; a timeout renders Unknown, never
                    // a stale report - no independent desktop scan, no
                    // steady-state polls: the accent read, the query and the
                    // frontmost read run only when a rebuild is actually
                    // due). The pager inputs ride the same gate: the last
                    // applied reply presentation plus its workspace
                    // bindings, the loop's highlight style, and the live
                    // accent (resolved per paint, never a frozen boot
                    // snapshot). Clicks drain against this same fresh row
                    // below.
                    if indicator.armed() && handle.select_pager_held() {
                        // The item is one coherent capture across all of
                        // its groups. Preserve that paint, not the inputs
                        // tied to its pre-effect selectors.
                        indicator.hold_inputs();
                    } else if indicator.armed()
                        && let Some(live) = last_snapshot.as_ref()
                    {
                        let observations = handle.diagnostics().observations_published;
                        let accent = crate::ffi::border_system_accent();
                        let indicator_revision = handle.indicator_revision();
                        if indicator.needs_tick(
                            live.revision,
                            observations,
                            accent,
                            indicator_revision,
                        ) {
                            let report =
                                handle.query_workspace_occupancy(Duration::from_millis(100));
                            let frontmost_pid = crate::ffi::frontmost_app()
                                .and_then(|(pid, _)| u32::try_from(pid).ok())
                                .filter(|pid| *pid > 1);
                            let crate::runtime::IndicatorRenderSnapshot {
                                presentation: snapshot_presentation,
                                bindings: snapshot_bindings,
                                desires: snapshot_desires,
                                core_generation: snapshot_generation,
                                revision: snapshot_revision,
                                observation_seq: snapshot_observation_seq,
                                detached: snapshot_detached,
                                capture: snapshot_capture,
                            } = handle.last_indicator_render_snapshot();
                            let detached_stamp =
                                crate::workspace_indicator::FullscreenRenderStamp {
                                    generation: snapshot_generation.clone(),
                                    revision: snapshot_revision,
                                    observation_seq: snapshot_observation_seq,
                                };
                            let submit_clock = crate::stage_timing::PhaseClock::start();
                            let pushed = indicator.tick(
                                &live.rows,
                                live.revision,
                                observations,
                                report,
                                snapshot_capture.as_ref(),
                                frontmost_pid,
                                &snapshot_presentation,
                                &snapshot_bindings,
                                &snapshot_desires,
                                &snapshot_detached,
                                &detached_stamp,
                                &snapshot_generation,
                                &request.pager_highlight,
                                accent,
                                indicator_revision,
                            );
                            // Change-only submit attribution under the latest
                            // publication (coalesced, never causal per-action
                            // render proof): duplicates/disarmed ticks push
                            // nothing and emit nothing.
                            if pushed {
                                handle.note_indicator_submit(submit_clock.elapsed());
                            }
                        }
                    }
                    (true, topology_changed)
                }
                Err(_) => {
                    handle.invalidate_topology();
                    topology_store.invalidate_context();
                    poll = TopologyPoll::new();
                    topology_failures += 1;
                    // Do not dispatch against the last good snapshot. A
                    // subsequent readable snapshot can reconsider the queue.
                    handle.discard_select_pending_sends();
                    select_controller.cancel();
                    indicator.teardown();
                    indicator.discard_clicks();
                    (false, false)
                }
            };
            let topology_recovered =
                std::mem::replace(&mut topology_was_unreadable, !topology_readable)
                    && topology_readable;

            // Focus evidence: workspace frontmost only (plain IDs). The main
            // thread performs no AX reads under any cadence - a hung app
            // must never stall the controller - so `ax_focus` stays `None`
            // here: each owning per-app AX thread reads the bounded
            // selected-oracle leg on its own thread and stamps it at send
            // time (never the diagnostic system-wide leg). Stale foreground
            // out of scope clears observed focus engine-side via
            // disagreement - never guessed here.
            let frontmost = crate::ffi::frontmost_app();
            let frontmost_pid = frontmost.as_ref().map(|(pid, _)| *pid as u32);
            handle.update_focus_evidence(FocusEvidence {
                frontmost_pid,
                frontmost_bundle: frontmost.map(|(_, bundle)| bundle),
                ax_focus: None,
            });

            // Product workspace drain: one claimed pending workspace action
            // runs its proven native leg with fresh topology/readback -
            // the tap callback and the serial engine handed off
            // asynchronously and never block. Selects (action plus, for
            // indicator clicks, the immutable render-time SID/revision
            // binding) run the proven native switch. Numbered sends 0..9
            // follow plus 1..9 stay
            // (engine-admitted; stays bindable unbound, so only the diag
            // chord delivers them): the send leg below
            // submits engine-admitted send claims to the dedicated
            // managed-send effect owner (fresh proof, tagged HID posts, and
            // bounded readback all run there - never on the engine or this
            // AppKit thread) and reconciles their completions nonblocking
            // on later ticks. The owner routes on the pinned intent
            // (forward drag for follows, forward drag plus released return
            // select for stays). Both lanes refuse unless exactly one native
            // display row exists (no first-display guessing), refuse bound
            // claims whose ordinal no longer names their SID or whose
            // revision drifted, and recheck session/Secure Input/lock-screen
            // before every effect. Unissued selects blocked by a host guard
            // stay parked until a fresh host turn; an issued effect is never
            // replayed. A claim still held at shutdown never dispatches.
            //
            // Live-send completion poll (nonblocking): reconcile at most
            // one settled effect per tick before draining new claims. The
            // effect owner proved arrival post-release; the transfer
            // feedback under the claim's operation identity settles the
            // core's retained transfer here (core owns select history, so
            // no send-driven previous-history notes). Focus follows through
            // the observation loop (the proof held focus on the subject at
            // every edge; no focus substitution actuation repairs a send).
            // Terminal settlements this body (any staged send/select
            // completion, whatever its outcome): drives the owner reread
            // bump plus the one-shot post-terminal early body below.
            let mut had_terminal = false;
            if let Some(settle) = send_controller.poll() {
                had_terminal = true;
                if let Some(report) = send_controller.take_native_report() {
                    handle.flush_lane_native(settle.target.operation_id(), report);
                }
                let outcome = crate::workspace_send::send_drain_outcome_for(settle.outcome);
                // Owner-verified trailing append: the created SID adopts
                // into lifecycle ownership here (token or not: the Space
                // persists even when the drag failed). The owner-verified
                // target SID stays drain-side for arrival proof only. The
                // desire-gated creation receipt rides alongside so the core
                // binds the appended native under the desire's identity.
                if let Some(proof) = settle.trailing.as_ref() {
                    if let Some(created) = proof.created
                        && let Err(reason) = trailing_lifecycle.adopt_created(created)
                    {
                        eprintln!(
                            "tiler-macos dev trailing adopt sid={created} refused reason={reason} complete=true",
                        );
                    }
                    if let Some(creation) = proof.creation.as_ref() {
                        handle.report_creation_attempt(
                            &creation.operation_id,
                            &creation.logical,
                            &creation.output.0,
                            creation.setter,
                            &creation.order_before,
                            &creation.order_after,
                            creation.created,
                            creation.attempt_ms,
                            creation.witness(),
                        );
                    }
                }
                // Stage the terminal receipt after trailing creation
                // staging (as before) and before the reread below, so
                // the fresh observations the bump triggers pair with the
                // already-queued row instead of racing its enqueue.
                handle.report_send_settle(&settle);
                // Every staged send terminal - verified arrival,
                // accepted-with-drift, unproven deadline, `Threw`, or proven
                // refusal - requests one whole-owner reread even at an
                // unchanged snapshot revision (the pre-poll snapshot in this
                // body predates the settlement; the owners' next pass must
                // re-observe rather than trust the backstop alone). The
                // terminal itself stands as staged; this only bumps the
                // existing generation, never retries native work. The bump
                // runs only after the terminal's receipt above queued, so
                // the fresh observations it triggers pair with that row.
                if terminal_settlement_requests_reread(true) {
                    handle.request_owner_reread();
                }
                eprintln!(
                    "tiler-macos send settled target={} outcome={:?} complete=true",
                    settle.target.target_sid(),
                    outcome,
                );
            }
            // Proof-less trailing completions (preparation refused or was
            // cancelled before binding): feedback-only settlement under the
            // operation identity - no history, no proof, never replayed.
            if let Some(refusal) = send_controller.poll_trailing_refusal() {
                if let Some(report) = send_controller.take_native_report() {
                    handle.flush_lane_native(&refusal.operation_id, report);
                }
                eprintln!(
                    "tiler-macos send trailing refused setter={:?} complete=true",
                    refusal.setter,
                );
                handle.report_send_outcome(
                    &refusal.operation_id,
                    None,
                    refusal.setter,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                );
            }
            // Dock-swipe select completion poll (nonblocking): reconcile at
            // most one settled select per tick before draining new claims.
            // The selection owner proved arrival event-driven off-main; the
            // trailing append proof adopts into lifecycle ownership here
            // (success or failure - the Space persists from the verified
            // append), while the proven outcome reports back under the
            // claim's operation identity.
            if let Some((completion, reaped)) = select_controller.poll() {
                let claim: Option<crate::runtime_types::ClaimedSelect> =
                    select_inflight_claim.take();
                if let Some(op) = completion.operation_id.as_deref()
                    && let Some(report) = select_controller.take_native_report()
                {
                    handle.flush_lane_native(op, report);
                }
                let latest = completion
                    .operation_id
                    .as_deref()
                    .zip(completion.target_output.as_ref())
                    .is_some_and(|(op, output)| handle.select_completion_is_latest(op, output));
                adopt_select_completion(&handle, &mut trailing_lifecycle, &completion);
                let action = claim
                    .as_ref()
                    .and_then(|claim| crate::workspace_input::workspace_action_id(&claim.action));
                let mut retry = false;
                let mut parked = false;
                if let (Some(claim), Some(permit)) = (claim, completion.issue_permit.as_ref()) {
                    if completion.superseded && handle.release_select_slot_sealed(permit) {
                        retry = handle.requeue_select_claim(claim);
                    } else if completion.result.is_err() && !completion.view_called {
                        parked = handle.park_select_claim(claim, permit);
                    }
                }
                let staged = !retry && report_select_completion(&handle, &completion, parked);
                had_terminal |= staged;
                if terminal_settlement_requests_reread(staged) || retry {
                    handle.request_owner_reread();
                }
                // Frontmost owner for arrival-bound focus release below
                // (the evidence update above already stamped this tick's
                // foreground; the release fences a user move after the
                // select against the bound intent).
                let release_frontmost = frontmost_pid;
                match completion.result.as_ref() {
                    Ok(success) => {
                        eprintln!(
                            "tiler-macos dev select action={} changed={} caffeinate_reaped={} complete=true",
                            completion
                                .operation_id
                                .as_deref()
                                .or(action)
                                .unwrap_or("unknown-select"),
                            success.effect.changed,
                            reaped,
                        );
                        // If this operation is still current, the existing
                        // exact arrival, identity and foreground fences
                        // still have to prove focus separately.
                        if latest {
                            handle.release_selection_focus(
                                completion.operation_id.as_deref(),
                                success.post,
                                release_frontmost,
                            );
                        }
                    }
                    Err(failure) if completion.superseded => {
                        eprintln!(
                            "tiler-macos dev select action={} superseded reason={} complete=false",
                            completion
                                .operation_id
                                .as_deref()
                                .or(action)
                                .unwrap_or("unknown-select"),
                            failure.reason,
                        );
                    }
                    Err(failure) => {
                        eprintln!(
                            "tiler-macos dev select action={} refused reason={} complete=false",
                            completion
                                .operation_id
                                .as_deref()
                                .or(action)
                                .unwrap_or("unknown-select"),
                            failure.reason,
                        );
                        // Refused arrival proves nothing: the deferred focus
                        // intent (if any) must never fire.
                        if !parked {
                            handle.drop_selection_focus(completion.operation_id.as_deref());
                        }
                    }
                }
            }
            // The settle polls above took whatever staged (each take clears
            // its handoff wake): the wake that ran this body early is spent.
            // A settle landing after the polls re-arms through `finish` and
            // wakes the next iteration. When this body itself settled a terminal,
            // re-arm exactly one early body (`post-terminal-reread`) so the
            // post-settlement native topology re-read, the pending creation
            // receipt observe, and the reread-bump propagation above never
            // wait out the cadence. The one-shot is for actual feedback,
            // not for reconsidering an unissued select.
            effects_pending = post_terminal_early_body_due(had_terminal);
            let select_guards_open = !secure_active && topology_readable;
            if !select_guards_open {
                handle.note_select_guard_closed(now);
            }
            if select_guards_open
                && (display_notified
                    || settled_display_refresh
                    || topology_changed
                    || topology_recovered
                    || frontmost_recovered
                    || secure_cleared)
            {
                handle.resume_parked_selects();
            }
            // The stashed claim wake is spent at this drain site: the slot
            // itself is the truth below, so a claim stored between the
            // pre-gate take and this site still drains here. A busy-deferred
            // claim relies on the settle wake; an unissued guard block
            // waits for a host change, not a retained wake hint.
            claim_pending = false;
            // Explicit cross-lane exclusion: the send owner and the select
            // owner never actuate concurrently. While either lane is
            // inflight the pending claim waits for a later tick (the slot
            // stays pending - never claimed, never dropped here).
            let effects_busy = select_controller.is_busy() || send_controller.is_busy();
            if !effects_busy
                && select_guards_open
                && let Some(claim) = handle.claim_select_for_drain()
            {
                let id = crate::workspace_input::workspace_action_id(&claim.action)
                    .unwrap_or("unknown-select");
                // The operation identity rides out of the claim before the
                // drain consumes it: the proven outcome reports back under
                // the same id so the core settles its planner-owned view
                // target (selects) or window transfer (sends) - never
                // replayed. The trailing token rides out the same way so
                // the drain pairs the engine-minted pending token with its
                // exact native append proof.
                let operation_id = claim.operation_id.clone();
                // Numbered sends 1..9 route to the dedicated effect owner
                // (follows and stays share the single-flight lane; stays
                // still refused at the engine capability gate until a
                // reviewed arming, so no product stay reaches here yet).
                // Trailing send-0 follow routes the same lane (armed: the
                // drain ensures the
                // target natively first (reuse-or-append), binds it to the
                // admitted original pins, and submits the pinned target.
                let is_send = matches!(
                    claim.action,
                    crate::runtime_types::InputSemanticAction::WorkspaceSend { index: 1..=9, .. }
                        | crate::runtime_types::InputSemanticAction::WorkspaceSend {
                            index: 0,
                            follow: true,
                        }
                );
                let permit = if is_send {
                    None
                } else {
                    handle.select_issue_permit(&claim)
                };
                if is_send {
                    // Reply-driven sends route to the dedicated effect owner
                    // with reply-bound native targets (follows and stays
                    // share the single-flight lane; stays still refused at
                    // the engine capability gate until a reviewed arming, so
                    // no product stay reaches here yet). The reply binding
                    // (accepted transfer target plus its live native
                    // binding) authorizes the native send through a live SID
                    // lookup at submit. The drain route below is the shared
                    // [`route_send_claim_for_drain`](crate::workspace_send::route_send_claim_for_drain)
                    // seam (production and tests execute the same branch):
                    // bound targets keep the pinned numbered lane, while an
                    // unbound target whose current correlated reply
                    // explicitly requests backing routes through the
                    // existing desire-driven creation executor regardless
                    // of the original digit. No desire means no creation:
                    // unbound targets without a matched desire refuse here
                    // before any post (missing bindings never create). No
                    // local reuse-or-append preparation runs on the main
                    // thread.
                    // Follow-history attribution from this tick's fresh user
                    // row (single reads, never a poll): the display plus the
                    // source Space the send follows away from. A row that is
                    // unreadable here refuses the submit before any post.
                    let row = last_snapshot.as_ref().and_then(|live| {
                        crate::workspace_select::user_row_from_rows(&live.rows, 0).ok()
                    });
                    // Admission trace, formatted before the submit consumes
                    // the row: pins the exact subject/target/source/op while
                    // the run lives. Emitted on the submitted path only.
                    let admitted = row.as_ref().map(|row| {
                        crate::workspace_send::format_send_admitted_line(
                            id,
                            claim.send_subject.as_deref().unwrap_or("none"),
                            claim.expected_sid.unwrap_or(0),
                            row.current,
                            &row.display,
                            claim.operation_id.as_deref().unwrap_or("none"),
                            claim.topology_revision,
                            crate::input_eligibility::now_ms(),
                        )
                    });
                    let route = crate::workspace_send::route_send_claim_for_drain(&claim);
                    let submit = match row {
                        Some(row) => {
                            if route == crate::workspace_send::SendDrainRoute::CreationBacked {
                                let legs = crate::workspace_send::send_creation_legs_for_drain(
                                    handle.published_display_inputs().as_ref(),
                                );
                                match legs {
                                    Ok(legs) => {
                                        let handle_clone = handle.clone();
                                        let display = row.display.clone();
                                        let from = row.current;
                                        let gate = fixture_gate.clone();
                                        send_controller.submit_trailing(
                                            &claim,
                                            crate::workspace_send::TrailingSubmit {
                                                display_index: legs.display_index,
                                                pinned_cgid: legs.pinned_cgid,
                                                pinned_uuid: &legs.pinned_uuid,
                                                display: &display,
                                                from,
                                                trailing_enabled:
                                                    crate::workspace_input::TRAILING_CAPABILITY_ENABLED,
                                            },
                                            move || {
                                                crate::workspace_send_native::LiveManagedSendBackend::new(
                                                    crate::workspace_send_native::OsSendReaders::live(handle_clone).with_fixture_gate(gate.clone()),
                                                ).with_fixture_gate(gate.clone())
                                            },
                                        )
                                    }
                                    Err(reason) => Err(reason),
                                }
                            } else {
                                let handle_clone = handle.clone();
                                let gate = fixture_gate.clone();
                                send_controller.submit(
                                    &claim,
                                    &row.display,
                                    row.current,
                                    move || {
                                        crate::workspace_send_native::LiveManagedSendBackend::new(
                                            crate::workspace_send_native::OsSendReaders::live(
                                                handle_clone,
                                            )
                                            .with_fixture_gate(gate.clone()),
                                        )
                                        .with_fixture_gate(gate.clone())
                                    },
                                )
                            }
                        }
                        None => {
                            Err("product send refuses: fresh row unreadable at submit".to_owned())
                        }
                    };
                    handle.release_select_after_drain();
                    match submit {
                        Ok(()) => {
                            eprintln!(
                                "{}",
                                admitted
                                    .as_deref()
                                    .unwrap_or("tiler-macos send admitted missing-context")
                            );
                        }
                        Err(reason) => {
                            eprintln!(
                                "tiler-macos dev send action={} refused reason={} complete=false",
                                id, reason,
                            );
                            if let Some(operation_id) = operation_id.as_deref() {
                                // Submit-time refusals never actuated (no
                                // post performed): stage `Refused` with no
                                // reads so the transfer holds without
                                // actuation — never a verdict. No selector
                                // ran, so there is no follow-view receipt.
                                handle.report_send_outcome(
                                    operation_id,
                                    claim.select_target_output.as_deref(),
                                    tiler_core::world_report::FrameSetter::Refused,
                                    None,
                                    None,
                                    None,
                                    None,
                                    claim.select_baseline,
                                    None,
                                );
                            }
                        }
                    }
                } else if operation_id.is_some() && permit.is_none() {
                    // A send reservation or coherent revocation can win
                    // between claim and permit acquisition.
                    handle.release_select_after_drain();
                    handle.requeue_select_claim(claim);
                } else {
                    // Product selects ride the serialized Dock-swipe
                    // selection owner: this thread only submits nonblocking
                    // (never waits) and reconciles the completion on a
                    // later tick above. The core owns previous history and
                    // targeting; the owner holds only trailing creation
                    // proofs and reads fresh gates itself immediately
                    // before effecting; this side only pins the plain-data
                    // display legs. Proof adopts from the completion on
                    // BOTH outcomes.
                    select_controller.set_issue_permit(permit.clone());
                    let published = handle.published_display_inputs();
                    let wake = handle.select_wake();
                    let membership =
                        crate::detached_membership::MembershipProbe::from_runtime(&handle);
                    let grouped_route = matches!(
                        &claim.action,
                        crate::runtime_types::InputSemanticAction::IndicatorSelectWorkspace { .. }
                    ) && published
                        .as_ref()
                        .is_some_and(|published| published.displays.len() > 1);
                    let detached_fullscreen_route = matches!(
                        &claim.action,
                        crate::runtime_types::InputSemanticAction::IndicatorSelectFullscreenSlot { .. }
                    );
                    let fullscreen_labels =
                        detached_fullscreen_route.then_some((id, "mc-pinned-fullscreen"));
                    // Pinned keyboard selection takes the per-output route on
                    // any published count only when the reply already bound a
                    // target output: numbered/relative/previous and
                    // detached-involved claims on two or more displays, and on
                    // one display every claim whose dispatch may reach pinned
                    // Mission Control (a detached route, or a bound
                    // existing-Space keyboard select while separate Spaces is
                    // proven on). That pins the reply output through the exact
                    // CG/UUID/fresh-row join, so a one-display targeted-swipe
                    // refusal falls back to pinned selection only with exact
                    // identity. Ordinary separate-off/unknown Dock behavior, an
                    // unbound ordinary select, and a trailing index-0 creation
                    // keep the legacy single-display submit; a bound trailing
                    // reuse selects its exact existing Space.
                    let keyboard_shape =
                        crate::workspace_input::is_keyboard_select_shape(&claim.action);
                    let pinned_keyboard_route = claim.select_target_output.is_some()
                        && keyboard_shape
                        && published.as_ref().is_some_and(|published| {
                            match published.displays.len() {
                                0 => false,
                                1 => crate::workspace_input::single_display_pinned_submit(
                                    &claim,
                                    published.separate,
                                ),
                                _ => true,
                            }
                        });
                    let submit = match (last_snapshot.as_ref(), published, wake) {
                        (Some(live_snapshot), Some(published), Some(wake)) if grouped_route => {
                            match crate::select_owner::multi_indicator_submit_display(
                                &claim,
                                &published,
                                &live_snapshot.rows,
                            ) {
                                Ok((display_index, pinned_cgid, pinned_uuid)) => {
                                    select_controller.submit(
                                        &claim,
                                        crate::select_owner::SelectSubmit {
                                            display_index,
                                            pinned_cgid,
                                            pinned_uuid: &pinned_uuid,
                                            published_displays: &published.displays,
                                            published_separate: published.separate,
                                            trailing_enabled:
                                                crate::workspace_input::TRAILING_CAPABILITY_ENABLED,
                                            membership: Some(membership.clone()),
                                            wake: &wake,
                                            fullscreen_labels: None,
                                        },
                                    )
                                }
                                Err(reason) => Err(reason),
                            }
                        }
                        (Some(live_snapshot), Some(published), Some(wake))
                            if detached_fullscreen_route =>
                        {
                            match crate::select_owner::detached_fullscreen_submit_display(
                                &claim,
                                &published,
                                &live_snapshot.rows,
                            ) {
                                Ok((display_index, pinned_cgid, pinned_uuid)) => {
                                    select_controller.submit(
                                        &claim,
                                        crate::select_owner::SelectSubmit {
                                            display_index,
                                            pinned_cgid,
                                            pinned_uuid: &pinned_uuid,
                                            published_displays: &published.displays,
                                            published_separate: published.separate,
                                            trailing_enabled:
                                                crate::workspace_input::TRAILING_CAPABILITY_ENABLED,
                                            membership: Some(membership.clone()),
                                            wake: &wake,
                                            fullscreen_labels,
                                        },
                                    )
                                }
                                Err(reason) => Err(reason),
                            }
                        }
                        (Some(live_snapshot), Some(published), Some(wake))
                            if pinned_keyboard_route =>
                        {
                            match crate::select_owner::multi_keyboard_submit_display(
                                &claim,
                                &published,
                                &live_snapshot.rows,
                            ) {
                                Ok((display_index, pinned_cgid, pinned_uuid)) => {
                                    select_controller.submit(
                                        &claim,
                                        crate::select_owner::SelectSubmit {
                                            display_index,
                                            pinned_cgid,
                                            pinned_uuid: &pinned_uuid,
                                            published_displays: &published.displays,
                                            published_separate: published.separate,
                                            trailing_enabled:
                                                crate::workspace_input::TRAILING_CAPABILITY_ENABLED,
                                            membership: Some(membership.clone()),
                                            wake: &wake,
                                            fullscreen_labels: None,
                                        },
                                    )
                                }
                                Err(reason) => Err(reason),
                            }
                        }
                        (Some(live_snapshot), Some(published), Some(wake))
                            if published.displays.len() == 1
                                && crate::workspace_select::user_row_from_rows(
                                    &live_snapshot.rows,
                                    0,
                                )
                                .is_ok() =>
                        {
                            match (
                                published.displays[0].uuid.clone(),
                                published.displays[0].cg_id,
                            ) {
                                (Some(uuid), cgid) if cgid != 0 => select_controller.submit(
                                    &claim,
                                    crate::select_owner::SelectSubmit {
                                        display_index: 0,
                                        pinned_cgid: cgid,
                                        pinned_uuid: &uuid,
                                        published_displays: &published.displays,
                                        published_separate: published.separate,
                                        trailing_enabled:
                                            crate::workspace_input::TRAILING_CAPABILITY_ENABLED,
                                        membership: Some(membership.clone()),
                                        wake: &wake,
                                        fullscreen_labels: None,
                                    },
                                ),
                                _ => Err(
                                    "product select refuses: published display legs unpinned"
                                        .to_owned(),
                                ),
                            }
                        }
                        _ => Err(
                            "product select refuses: fresh row, display legs, or select wake unpublished"
                                .to_owned(),
                        ),
                    };
                    select_controller.set_issue_permit(None);
                    handle.release_select_after_drain();
                    match submit {
                        Ok(()) => {
                            let route = if grouped_route {
                                "mc-pinned"
                            } else if let Some((_, route)) = fullscreen_labels {
                                route
                            } else if pinned_keyboard_route {
                                "dock-swipe-pinned"
                            } else {
                                "dock-swipe"
                            };
                            eprintln!(
                                "tiler-macos dev select action={id} submitted route={route} output={} complete=false",
                                claim.select_target_output.as_deref().unwrap_or("none"),
                            );
                            select_inflight_claim = Some(claim);
                        }
                        Err(reason) => {
                            if let Some(permit) = permit.as_ref()
                                && !handle.park_select_claim(claim, permit)
                            {
                                handle.abandon_select_completion(permit);
                            }
                            eprintln!(
                                "tiler-macos dev select action={} submit-failed reason={} complete=false",
                                id, reason,
                            );
                        }
                    }
                }
            }

            // Indicator click drain against the cadence's fresh user row and
            // revision: rebuilt UI, moved topology, moved rows, and
            // past-nine positions all refuse before any backend touch, and
            // the rest submit through the guarded engine lane with their
            // immutable binding (same gates, same verified arrival - never
            // a stale index select). Diagnostic-only trailing-click
            // injection (single-shot): the actual rendered trailing
            // binding loops back through the click channel ahead of this
            // drain, which still fences it fresh below.
            if request.diag_trailing_click && !diag_trailing_injected {
                match indicator.diag_inject_rendered_trailing() {
                    Ok(line) => {
                        eprintln!("{line}");
                        diag_trailing_injected = true;
                    }
                    Err(_) => {
                        // No live trailing slot yet (or the channel is
                        // full): retry next tick, still exactly one
                        // injection per run. Silence keeps the cadence
                        // log bounded; the render lines carry the slot
                        // evidence meanwhile.
                    }
                }
            }
            // Quit recheck immediately before the drains: service points
            // earlier in this body (menu rebuilds, event pumps) can
            // re-enter AppKit menu tracking, so a pick landing since the
            // loop-top check must still win over the queued picks below.
            // The two drains sit adjacent with no service point between
            // them, so no second gate is needed inside.
            if indicator.poll_quit() {
                stopped = true;
                break;
            }
            if indicator.armed() && handle.select_pager_held() {
                indicator.hold_inputs();
            } else if indicator.armed()
                && let Some(live) = last_snapshot.as_ref()
            {
                // Core clicks resolve their own output and must not be
                // gated on display 0 being readable; only the legacy
                // native-order path needs that single row.
                let fresh_row = crate::workspace_select::user_row_from_rows(&live.rows, 0).ok();
                // A single-display core click still needs that one row
                // (the submit route keeps its exact old gate); only a
                // genuinely multi-display publication may drain core
                // clicks without display 0. Legacy clicks always need it.
                let multi_published = handle
                    .published_display_inputs()
                    .is_some_and(|published| published.displays.len() > 1);
                if fresh_row.is_some() || multi_published {
                    indicator.drain_clicks(fresh_row.as_ref(), &live.rows, live.revision, &handle);
                    indicator.drain_toggles(&handle);
                }
            }

            // Discovery: running scoped apps bind launchDate/exe/bundle and
            // launch async (never blocking AppKit); vanished apps terminate
            // without blocking; a launch-date change relaunches the
            // lifetime. No titles, no exe paths in any log. Event-first:
            // a launch/terminate notification (or the discovery deadline)
            // runs the pass; a refused launch grant retries bounded
            // times, then waits for the backstop/event deadline.
            if discovery_schedule.due(now) || discovery_pending {
                discovery_pending = false;
                let via_retry = discovery_schedule.via_retry();
                discovery_schedule.begin_pass(now, via_retry);
                let mut refused_any = false;
                let mut live: BTreeSet<u32> = BTreeSet::new();
                for (pid_i32, bundle) in crate::ffi::running_apps() {
                    if pid_i32 <= 1 {
                        continue;
                    }
                    let pid = pid_i32 as u32;
                    if !selection_launchable(&selection, pid, &bundle) {
                        continue;
                    }
                    live.insert(pid);
                    let launch_date = crate::ffi::ns_app_identity_for_pid(pid_i32).launch_date;
                    let drifted = tracked
                        .get(&pid)
                        .map(|t| t.launch_date != launch_date)
                        .unwrap_or(true);
                    if !drifted {
                        // One bounded replacement per tracked identity
                        // for a settled temporary startup failure; the
                        // call spends the budget before launching, so a
                        // refusal counts once and cannot re-arm it.
                        let outcome = tracked.get_mut(&pid).map(|t| {
                            handle.retry_settled_startup_failure(pid, &mut t.startup_retry_used)
                        });
                        match outcome {
                            Some(Some(Ok(_))) => {
                                launched += 1;
                            }
                            Some(Some(Err(_))) => {
                                launch_refused += 1;
                            }
                            _ => {}
                        }
                        continue;
                    }
                    if tracked.remove(&pid).is_some() {
                        handle.terminate_app(pid);
                        border_store.invalidate_pid(pid);
                        terminated += 1;
                    }
                    match handle.launch_app_async(pid) {
                        Ok(_) => {
                            tracked.insert(
                                pid,
                                TrackedApp {
                                    launch_date,
                                    startup_retry_used: false,
                                },
                            );
                            launched += 1;
                        }
                        Err(_) => {
                            launch_refused += 1;
                            refused_any = true;
                        }
                    }
                }
                for pid in tracked
                    .keys()
                    .copied()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .filter(|pid| !live.contains(pid))
                {
                    handle.terminate_app(pid);
                    border_store.invalidate_pid(pid);
                    tracked.remove(&pid);
                    terminated += 1;
                }
                if refused_any {
                    discovery_schedule.note_refused(now);
                }
            }

            // Active border: join the frontmost PID's owner-published
            // facts with the live verdict and drive the one main-thread
            // carrier. Change-only and silent on steady state (no polling
            // threads: owner notifications plus the ~1 s backstop refresh
            // the records this reads; the 250 ms cadence only re-joins).
            border_tick_once(
                &selection,
                &border_store,
                &topology_store,
                &mut border_controller,
                &mut border_carrier,
                &request.border,
                last_snapshot.as_ref(),
                &handle,
            );
            // Meta+left drag preview (armed routes only): drain tap
            // batches, fence, one Engine contact, filled carrier.
            if let Some(drag) = drag_state.as_mut() {
                crate::drag_session::drag_turn_once(
                    &selection,
                    &border_store,
                    &topology_store,
                    drag,
                    last_snapshot.as_ref(),
                    &handle,
                );
            }
            // `cadence_guard` drops here: notes the body interval.
        }

        // The shutdown drain window opens now: the select-main channel
        // admits only cleanup-scope tickets (genuine readback/close of
        // an already-issued effect), each capped at the drain deadline
        // below; queued normal tickets are suppressed never-called and
        // no ordinary claim is serviced from here on. The existing
        // bounded drain loops below service those cleanup tickets
        // (host-gated, no gate bypass); the channel closes at drain end.
        let drain_deadline = Instant::now() + SHUTDOWN_BOUND;
        select_main.begin_cleanup_only(drain_deadline);

        // Worker readiness at teardown (main thread never waited on it).
        let mut workers_ready = 0u64;
        let mut workers_failed = 0u64;
        for pid in tracked.keys() {
            match handle.worker_ready(*pid) {
                WorkerReadiness::Ready => workers_ready += 1,
                WorkerReadiness::Failed(_) => workers_failed += 1,
                WorkerReadiness::Pending | WorkerReadiness::UnknownPid => {}
            }
        }
        // Drag-preview teardown: disarm the Escape watch, stop exactly
        // the owned tap thread (own flag plus join), and publish its
        // final report. A tap-thread refusal parks the arm with its
        // reason (terminal evidence, never a silent loss). The carrier
        // destroys through its guard `Drop` at scope end.
        drag_escape_armed.store(false, std::sync::atomic::Ordering::SeqCst);
        let (drag_report, drag_previews, drag_drops, drag_cancels) = match drag_state.as_mut() {
            Some(drag) => {
                let (report, refusal) = drag.stop_owner();
                if let Some(reason) = refusal {
                    drag_parked = Some(reason);
                }
                (Some(report), drag.previews, drag.drops, drag.cancels)
            }
            None => (None, 0, 0, 0),
        };
        // Bounded shutdown independent of blocked AX: only proven exits
        // join; the rest retain for reap. Windows stay in place - nothing
        // restores geometry on any path. The independent stop-file watcher
        // was installed before runtime startup and disarms by waking its park.
        // Indicator teardown first: remove the status item explicitly (the
        // guard `Drop` below is the backstop); queued clicks were already
        // refused on every gate above.
        indicator.teardown();
        let (indicator_updates, indicator_clicks) = (indicator.updates(), indicator.clicks());
        // Live-select cooperative shutdown drain: new admissions already
        // stopped with the loop exit above - no claim is submitted past
        // this point, and the select-main channel (cleanup-only above)
        // admits no normal ticket here. An already-staged completion
        // settles inline exactly like the live poll; otherwise the
        // inflight job is cancelled and the main thread parks
        // event-driven while polling nonblocking (and servicing
        // cleanup-scope tickets, host-gated) until the terminal
        // completion stages or the bound expires. The proof adopts exactly like the live poll on BOTH
        // outcomes, so a late append is never silently lost. Only then is
        // the owner stop-signalled and reaped once finished, and only then
        // does the preexisting main-thread trailing cleanup below run.
        // Runs before the send shutdown so lane teardown order is
        // deterministic. The bound reuses `SHUTDOWN_BOUND` for the
        // asynchronous waits: a cancelled job settles promptly through
        // its latch, but a wedged owner (hung WindowServer/AX leg inside
        // the off-main MC create) must never stall the main thread here
        // - expiry reports unclean with the retained ownership, never
        // clean. Residual bound (no exact hard lifetime claimed beyond
        // the named constants): the park/poll waits of this drain spend
        // at most `SHUTDOWN_BOUND`, after which trailing cleanup (at most
        // `TRAILING_CLEANUP_BUDGET_SECS`) plus the runtime shutdown
        // (`SHUTDOWN_BOUND`) still follow - a fully wedged shutdown can
        // therefore overrun the watchdog grace into its forced dirty exit,
        // which stays honest (never a success claim). One exception to
        // the wait bound: a synchronous native callback already claimed
        // on this main thread during the drain (the dispatch seam,
        // including its Mission Control `launchApplication:` toggle)
        // cannot be preempted and can overrun `SHUTDOWN_BOUND` until it
        // returns - see `ffi::mc_launch_toggle`. The common path (no
        // owned SIDs, prompt cancel) settles in milliseconds.
        let mut select_unclean: Option<String> = None;
        if let Some((completion, reaped)) = select_controller.poll() {
            settle_select_at_shutdown(&handle, &mut trailing_lifecycle, completion, reaped);
        }
        if select_controller.is_busy() {
            select_controller.cancel();
            while select_controller.is_busy() && Instant::now() < drain_deadline {
                let seen = wake_signal.generation();
                if let Some((completion, reaped)) = select_controller.poll() {
                    settle_select_at_shutdown(&handle, &mut trailing_lifecycle, completion, reaped);
                }
                // Service one cleanup-scope ticket (if any) between
                // polls: cleanup of the cancelled job's already-issued
                // effect still completes here, and its publication
                // signals the shared wake the park below waits on.
                service_select_main_drain(&select_main, controller_state.session_hint(), mtm);
                if select_controller.is_busy() {
                    // Wait event-driven: the owner's terminal `finish`
                    // pokes the wake (flag-set then signal), so this
                    // returns on the completion instead of a quantum. The
                    // bound stays the shutdown failure backstop.
                    park_shutdown(&app, &main_wake, seen, drain_deadline);
                }
            }
            if select_controller.is_busy() {
                select_unclean = Some(
                    "select drain expired with an inflight job; terminal proof unadopted"
                        .to_owned(),
                );
            }
        }
        select_controller.request_shutdown();
        while Instant::now() < drain_deadline {
            let seen = wake_signal.generation();
            if select_controller.is_finished() {
                break;
            }
            service_select_main_drain(&select_main, controller_state.session_hint(), mtm);
            park_shutdown(&app, &main_wake, seen, drain_deadline);
        }
        match select_controller.try_reap() {
            Some(_) => {}
            None => {
                select_unclean =
                    Some("select owner still live at the drain bound; lane retained".to_owned());
            }
        }
        // Drain end: close the channel for good. A still-pending
        // ticket (wedged owner mid-cleanup) is suppressed so its wait
        // fails closed promptly; no ordinary claim is serviced past
        // this point.
        select_main.close();
        if let Some(reason) = select_unclean.as_ref() {
            eprintln!(
                "tiler-macos dev select shutdown unclean reason={reason} owned={:?} complete=false",
                trailing_lifecycle.owned(),
            );
        }
        // Live-send terminal shutdown (nonblocking): take a terminal
        // completion poll first, then stop-request, finished-only reap, and
        // retention of an unfinished exact owner for eventual reap. A
        // dropped inflight settles honestly (possibly-executed when the
        // owner may have actuated, proven-refused otherwise) so the core
        // never retains a transfer the drain abandoned. Runs before the
        // runtime shutdown so the feedback still enqueues.
        if let Some(outcome) = send_controller.shutdown() {
            match outcome {
                crate::workspace_send::ShutdownOutcome::Settle(settle) => {
                    let outcome = crate::workspace_send::send_drain_outcome_for(settle.outcome);
                    // Core owns select history, so no follow-history notes
                    // at shutdown (or live): the retained previous-toggle
                    // resolves core-side. Terminal trailing creation adopts
                    // here too (same ownership rule as the live settle: the
                    // Space persists).
                    if let Some(proof) = settle.trailing.as_ref()
                        && let Some(created) = proof.created
                        && let Err(reason) = trailing_lifecycle.adopt_created(created)
                    {
                        eprintln!(
                            "tiler-macos dev trailing adopt sid={created} refused reason={reason} complete=true",
                        );
                    }
                    if let Some(creation) = settle
                        .trailing
                        .as_ref()
                        .and_then(|proof| proof.creation.as_ref())
                    {
                        handle.report_creation_attempt(
                            &creation.operation_id,
                            &creation.logical,
                            &creation.output.0,
                            creation.setter,
                            &creation.order_before,
                            &creation.order_after,
                            creation.created,
                            creation.attempt_ms,
                            creation.witness(),
                        );
                    }
                    eprintln!(
                        "tiler-macos send settled at shutdown target={} outcome={:?} complete=true",
                        settle.target.target_sid(),
                        outcome,
                    );
                    // Same staging boundary as live; no reread trigger
                    // races this enqueue at shutdown.
                    handle.report_send_settle(&settle);
                }
                crate::workspace_send::ShutdownOutcome::TrailingRefusal(refusal) => {
                    // Preparation never bound a target: feedback-only
                    // settlement under the operation identity, no history.
                    eprintln!(
                        "tiler-macos send trailing refused at shutdown setter={:?} complete=true",
                        refusal.setter,
                    );
                    handle.report_send_outcome(
                        &refusal.operation_id,
                        None,
                        refusal.setter,
                        None,
                        None,
                        None,
                        None,
                        None,
                        None,
                    );
                }
            }
        }
        // Trailing shutdown cleanup (bounded, main thread only): each
        // removal re-proves fresh - one fresh native row plus fresh
        // per-SID emptiness proof per iteration, then at most one verified
        // removal via the verified remover (which itself re-verifies
        // emptiness and row identity per SID) before forgetting it. A row
        // that moved under an earlier removal re-plans instead of removing
        // under a stale plan. Never replays uncertain removal: occupied,
        // current-owned, unknown-emptiness, absent, and below-floor SIDs all
        // report residue and stay owned; a failed removal logs residue and
        // stops (budget or drift will not clear on retry in the same
        // shutdown). No MC effects run here when the fresh row is
        // unreadable. Runs before the runtime shutdown so no engine/AppKit
        // work is in flight. Gated on a clean drained/reaped selector (see
        // `trailing_cleanup_decision`): an unclean drain retains every
        // owned SID as explicit residue and skips ALL cleanup effects, so
        // a still-live (possibly hung MC-create) owner never overlaps the
        // remover below.
        if !trailing_lifecycle.owned().is_empty() {
            match trailing_cleanup_decision(select_unclean.as_deref(), trailing_lifecycle.owned()) {
                Some(residue) => {
                    for line in residue {
                        eprintln!("{line}");
                    }
                }
                None => {
                    let mut budget = crate::mc_probe::ActionBudget::new(
                        crate::workspace_select::TRAILING_CLEANUP_BUDGET_SECS,
                    );
                    let mut dispatched = false;
                    for _ in 0..trailing_lifecycle.owned().len() {
                        let row = match snapshot_live() {
                            Ok((snapshot, _ns)) => {
                                match crate::workspace_select::user_row_from_rows(&snapshot.rows, 0)
                                {
                                    Ok(row) => row,
                                    Err(reason) => {
                                        eprintln!(
                                            "tiler-macos dev trailing cleanup skipped reason={} complete=true",
                                            reason,
                                        );
                                        break;
                                    }
                                }
                            }
                            Err(reason) => {
                                eprintln!(
                                    "tiler-macos dev trailing cleanup skipped reason={} complete=true",
                                    reason,
                                );
                                break;
                            }
                        };
                        let (removable, residue) =
                            trailing_lifecycle.cleanup_plan(&row.spaces, row.current, &|sid| {
                                crate::workspace_select::trailing_emptiness(sid, 0)
                            });
                        for sid in &residue {
                            eprintln!(
                                "tiler-macos dev trailing residue sid={} reason={} complete=true",
                                sid.0, sid.1,
                            );
                        }
                        let Some(sid) = removable.into_iter().next() else {
                            break;
                        };
                        match crate::mc_lifecycle::remove_sid_verified(
                            sid,
                            &mut budget,
                            false,
                            &mut dispatched,
                        ) {
                            Ok(_) => {
                                let _ = trailing_lifecycle.release_removed(sid);
                                eprintln!(
                                    "tiler-macos dev trailing removed sid={} complete=true",
                                    sid,
                                );
                            }
                            Err(reason) => {
                                eprintln!(
                                    "tiler-macos dev trailing residue sid={} reason={} complete=true",
                                    sid, reason,
                                );
                                break;
                            }
                        }
                    }
                }
            }
        }
        // Stop the hover observer before the engine: it submits through the
        // same inbox, so joining first guarantees no cursor sample races
        // shutdown (the handle's drop is the safety net).
        if let Some(observer) = cursor_observer.as_mut() {
            observer.stop();
        }
        let report = handle.shutdown(SHUTDOWN_BOUND);
        // One settled snapshot after the bounded runtime shutdown: identity
        // refusals were recorded at the factory as each generation failed,
        // so exited/replaced PIDs stay represented. A clean, fully joined
        // shutdown is required for completeness; an unclean one leaves the
        // tally an explicit lower bound (retained workers may still fail).
        let identity_refusals = identity_refusal_tally.snapshot();
        let identity_refusals_complete =
            report.outcome == crate::runtime::ShutdownOutcome::Clean && report.retained == 0;
        let diagnostics = handle.diagnostics();
        // Final input-owner evidence is read AFTER the bounded shutdown/join:
        // the tap source's Drop drains its last channel into the unhandled
        // total and republishes the cumulative report, so the stop summary
        // never rides an earlier pump-slice snapshot. A retained input owner
        // is already unclean and is reported by `shutdown_retained`.
        let (gated_ms, input_refusal, tap_report) = match &input {
            InputGuard::Tap(factory) => (
                factory.gated_ms(),
                early_refusal.clone().or_else(|| factory.refusal()),
                Some(factory.latest_report()),
            ),
            InputGuard::Off(_) => (0, early_refusal.clone(), None),
        };
        let consumed_refusals = if early_refusal.is_some() {
            Vec::new()
        } else {
            match &input {
                InputGuard::Tap(factory) => factory.consumed_refusals(),
                InputGuard::Off(_) => Vec::new(),
            }
        };
        let input_consumed_refused = consumed_refusals
            .iter()
            .fold(0u64, |total, row| total.saturating_add(row.count));
        let (input_matched, input_tap_dropped, input_tap_unhandled, input_tap_gated) =
            match (&input, tap_report) {
                (InputGuard::Tap(factory), Some(report)) => (
                    u64::from(report.matched),
                    u64::from(report.dropped),
                    factory.unhandled_edges(),
                    factory.gated_edges(),
                ),
                _ => (0, 0, 0, 0),
            };
        // Gated owned downs were consumed before the engine, so the input
        // owner's own ignored counter never saw them; fold them in once for
        // both the published edge count and the reconciliation bucket.
        let input_ignored = diagnostics.input_ignored.saturating_add(input_tap_gated);

        let input_tally = crate::native_input::TapEdgeTally {
            matched: input_matched,
            dispatched: diagnostics.input_dispatched,
            ignored: input_ignored,
            consumed_refused: input_consumed_refused,
            channel_dropped: input_tap_dropped,
            unhandled: input_tap_unhandled,
            dispatch_closed: diagnostics.input_dispatch_closed,
        };
        let input_reconciled = tap_report.is_none() || input_tally.reconciled();
        // Cancel only after shutdown: expiry before this point is a dirty
        // exit, never an unearned clean report.
        if let Some(watchdog) = watchdog.as_mut() {
            watchdog.disarm();
        }
        let outcome = if select_unclean.is_some() {
            "unclean-shutdown"
        } else if stopped {
            "stopped"
        } else if early_refusal.is_some() || input_refusal.is_some() {
            "input-refused"
        } else if report.outcome == crate::runtime::ShutdownOutcome::Clean {
            "completed"
        } else {
            "unclean-shutdown"
        };
        // Verified clean only with a clean bounded shutdown, no refusal,
        // and a clean select drain: the launcher parses this (never stderr
        // volume).
        let shutdown_clean = report.outcome == crate::runtime::ShutdownOutcome::Clean
            && input_refusal.is_none()
            && select_unclean.is_none();
        let body = TileOutcome {
            outcome: outcome.to_owned(),
            seconds: request.seconds,
            mode: mode_str(request.unscoped).to_owned(),
            unbounded,
            input: request.input,
            modifier: request.modifier.as_str().to_owned(),
            preset: request.preset.as_str().to_owned(),
            active_chords,
            scopes: request.scopes.clone(),
            excluded: request.excluded.clone(),
            launched,
            launch_refused,
            terminated,
            workers_ready,
            workers_failed,
            identity_refusals,
            identity_refusals_complete,
            topology_updates,
            topology_failures,
            display_events,
            lock_stops,
            secure_active_seen,
            gated_ms,
            input_refusal,
            tap_report,
            drag_parked,
            drag_report,
            drag_previews,
            drag_drops,
            drag_cancels,
            shutdown_outcome: format!("{:?}", report.outcome),
            shutdown_joined: report.joined,
            shutdown_retained: report.retained,
            shutdown_clean,
            input_forwarded: diagnostics.input_forwarded,
            input_ignored,
            input_matched,
            input_dispatched: diagnostics.input_dispatched,
            input_consumed_refused,
            input_consumed_refused_by_reason: consumed_refusals,
            input_tap_dropped,
            input_tap_unhandled,
            input_dispatch_closed: diagnostics.input_dispatch_closed,
            input_reconciled,
            input_refused_no_focus: diagnostics.input_refused_no_focus,
            input_select_enqueued: diagnostics.input_select_enqueued,
            input_select_refused: diagnostics.input_select_refused,
            indicator_updates,
            indicator_clicks,
            observations_published: diagnostics.observations_published,
            observation_failures: diagnostics.observation_failures,
            border_shows: border_controller.shows(),
            border_updates: border_controller.updates(),
            border_hides: border_controller.hides(),
            border_errors: border_controller.carrier_errors(),
            border_apply_lag_max_ms: border_controller.apply_lag_max_ms(),
            border_apply_samples: border_controller.apply_lag_samples(),
            note: "stop leaves windows in place; no restoration performed".to_owned(),
        };
        let body = serde_json::to_string(&body).map_err(|e| (1, e.to_string()))?;
        if outcome == "completed" {
            Ok(body)
        } else {
            Err((1, body))
        }
    }

    #[allow(dead_code)]
    fn gate_for_test(
        secure_active: Option<bool>,
        frontmost: Option<(i32, String)>,
        session: crate::ffi::SessionLock,
    ) -> Option<&'static str> {
        interception_gate(secure_active, frontmost, session)
    }

    #[cfg(test)]
    mod watchdog_tests {
        use super::*;

        #[test]
        fn limit_is_startup_plus_soft_plus_teardown_plus_grace() {
            assert_eq!(
                watchdog_limit(
                    Duration::from_secs(5),
                    30,
                    Duration::from_secs(5),
                    Duration::from_secs(30)
                ),
                Duration::from_secs(70)
            );
            assert_eq!(
                watchdog_limit(Duration::from_secs(5), 1, SHUTDOWN_BOUND, WATCHDOG_GRACE),
                Duration::from_secs(5) + Duration::from_secs(1) + SHUTDOWN_BOUND + WATCHDOG_GRACE
            );
        }

        #[test]
        fn stop_limit_is_teardown_plus_modest_grace() {
            assert_eq!(
                stop_limit(SHUTDOWN_BOUND, STOP_WATCHDOG_GRACE),
                SHUTDOWN_BOUND + STOP_WATCHDOG_GRACE
            );
            assert_eq!(
                stop_limit(Duration::from_secs(5), Duration::from_secs(10)),
                Duration::from_secs(15)
            );
        }

        #[test]
        fn disarm_cancels_before_the_limit() {
            // Armed long, disarmed at once: the waiter returns without
            // exiting (join proves the thread is gone; the test process
            // survives to assert).
            let mut watchdog = Watchdog::arm(Duration::from_secs(60)).expect("arm");
            watchdog.disarm();
        }

        #[test]
        fn run_stop_file_is_the_exact_run_directory_join() {
            // The watcher, startup check, and menu must agree on the
            // exact stop file; absent and empty run dirs have none.
            assert_eq!(run_stop_file(&None), None);
            assert_eq!(run_stop_file(&Some(String::new())), None);
            assert_eq!(
                run_stop_file(&Some("owned-run".to_owned())),
                Some(std::path::PathBuf::from("owned-run/stop-requested"))
            );
        }

        #[test]
        fn drop_disarms_without_explicit_call() {
            // Early-error shape: no explicit disarm, just scope exit. The
            // `Drop` backstop cancels the waiter (no delayed forced exit
            // survives the run).
            {
                let _watchdog = Watchdog::arm(Duration::from_secs(60)).expect("arm");
            }
        }
    }

    #[cfg(test)]
    mod border_placement_tests {
        use super::*;
        use crate::runtime_types::DesiredFrame;

        fn desired(window: &str) -> DesiredFrame {
            DesiredFrame {
                window: window.to_owned(),
                x: 0,
                y: 0,
                w: 100,
                h: 100,
            }
        }

        #[test]
        fn engine_places_joins_exact_pid_and_wid() {
            // Plan truth names exactly (4242, 7): same wid under another
            // PID, another wid under the same PID, and malformed IDs all
            // read unplaced.
            let plan = vec![desired("4242_7"), desired("4242_9"), desired("nope")];
            assert!(engine_places(&plan, 4242, 7));
            assert!(engine_places(&plan, 4242, 9));
            assert!(!engine_places(&plan, 9999, 7));
            assert!(!engine_places(&plan, 4242, 77));
            assert!(!engine_places(&[], 4242, 7));
        }

        #[test]
        fn display_publish_gate_covers_notify_recover_and_quiet() {
            // Notification republishes latest-wins even over a full slot.
            assert!(display_publish_due(true, true));
            assert!(display_publish_due(true, false));
            // An emptied slot (failed startup read, transient unreadable
            // snapshot) recovers on the next good snapshot unnotified.
            assert!(display_publish_due(false, false));
            // A quiet poll with a populated slot leaves it untouched.
            assert!(!display_publish_due(false, true));
        }

        #[test]
        fn border_fast_gate_needs_enabled_dirty_and_throttle() {
            // Disabled runs never join (but the peek/take protocol still
            // clears elsewhere - this pure gate only answers).
            assert!(!border_fast_due(false, true, Duration::from_secs(10)));
            assert!(!border_fast_due(true, false, Duration::from_secs(10)));
            // Throttle: a fresh burst waits out the minimum interval.
            assert!(!border_fast_due(true, true, Duration::from_millis(0)));
            assert!(!border_fast_due(true, true, Duration::from_millis(32)));
            assert!(border_fast_due(true, true, Duration::from_millis(33)));
            assert!(border_fast_due(true, true, Duration::from_secs(10)));
        }

        #[test]
        fn body_gate_runs_on_event_or_recovery_never_on_a_quantum() {
            // No event and no armed recovery deadline: the body stays
            // parked — there is no quantum anywhere in the schedule.
            assert!(!body_due(false, false));
            // Any stashed event arm (display, settle, claim, session
            // turn, discovery wake, indicator click) runs it early.
            assert!(body_due(false, true));
            // The armed recovery deadline alone also runs it.
            assert!(body_due(true, false));
            assert!(body_due(true, true));
        }

        #[test]
        fn recovery_pending_only_arms_on_genuine_reasons() {
            // Quiescent: no reason, no arm (the idle wake is gone).
            assert!(!recovery_pending(RecoveryReasons::default()));
            // Each genuine pending reason alone arms the cadence.
            for reasons in [
                RecoveryReasons {
                    receipts: true,
                    ..Default::default()
                },
                RecoveryReasons {
                    effects_inflight: true,
                    ..Default::default()
                },
                RecoveryReasons {
                    presentation_consumer: true,
                    ..Default::default()
                },
                RecoveryReasons {
                    topology_unavailable: true,
                    ..Default::default()
                },
            ] {
                assert!(recovery_pending(reasons));
            }
        }

        // Expectations below are phase-independent: relative to a tick
        // the shared grid itself produced (same pattern as the tap
        // quiet tests), never assuming where the process origin landed.

        #[test]
        fn recovery_cadence_arms_fresh_pending_on_the_grid() {
            // Fresh pending work arms the next shared tick (≤1 s away,
            // never immediate); arming at an exact tick takes the
            // following tick.
            let grid = HostRecoveryGrid::process(Instant::now());
            let now = Instant::now();
            let tick = grid.at_or_before(now + HOST_EVENT_FALLBACK);
            let mut cadence = RecoveryCadence::new(grid);
            assert_eq!(cadence.deadline(), None);
            assert!(!cadence.due(tick));
            cadence.arm(now);
            assert_eq!(cadence.deadline(), Some(tick));
            assert!(!cadence.due(tick - Duration::from_millis(1)));
            assert!(cadence.due(tick));
            let mut on_tick = RecoveryCadence::new(grid);
            on_tick.arm(tick);
            assert_eq!(on_tick.deadline(), Some(tick + HOST_EVENT_FALLBACK));
        }

        #[test]
        fn recovery_cadence_disarms_when_quiescent_and_rejoins_the_grid() {
            // Quiescence drops the deadline entirely; a fresh arm
            // rejoins the shared grid phase instead of drifting.
            let grid = HostRecoveryGrid::process(Instant::now());
            let now = Instant::now();
            let tick = grid.at_or_before(now + HOST_EVENT_FALLBACK);
            let mut cadence = RecoveryCadence::new(grid);
            cadence.arm(now);
            assert_eq!(cadence.deadline(), Some(tick));
            cadence.disarm();
            assert_eq!(cadence.deadline(), None);
            assert!(!cadence.due(tick + HOST_EVENT_FALLBACK * 10));
            cadence.arm(tick + Duration::from_millis(2_500));
            assert_eq!(cadence.deadline(), Some(tick + HOST_EVENT_FALLBACK * 3));
        }

        #[test]
        fn recovery_cadence_deadline_survives_events_and_fire_coalesces() {
            // Event bodies and re-arms preserve the armed deadline; a
            // due firing takes the next tick from the actual wake
            // instant, so a stall skips missed ticks with one firing.
            let grid = HostRecoveryGrid::process(Instant::now());
            let now = Instant::now();
            let tick = grid.at_or_before(now + HOST_EVENT_FALLBACK);
            let mut cadence = RecoveryCadence::new(grid);
            cadence.arm(now);
            let event_at = tick - Duration::from_millis(1);
            cadence.arm(event_at);
            assert!(!cadence.due(event_at));
            cadence.fire(event_at);
            assert_eq!(cadence.deadline(), Some(tick));
            assert!(cadence.due(tick));
            cadence.fire(tick);
            assert_eq!(cadence.deadline(), Some(tick + HOST_EVENT_FALLBACK));
            let late = tick + Duration::from_millis(5_500);
            assert!(cadence.due(late));
            cadence.fire(late);
            assert_eq!(cadence.deadline(), Some(tick + HOST_EVENT_FALLBACK * 6));
        }

        #[test]
        fn display_refresh_coalesces_then_rechecks_once() {
            let start = Instant::now();
            let at = |ms| start + Duration::from_millis(ms);
            let mut refresh = DisplayRefresh::default();
            assert!(!refresh.take_due(at(0)));
            refresh.notify(at(0));
            refresh.notify(at(40));
            assert!(!refresh.take_due(at(89)));
            assert!(refresh.take_due(at(90)));
            assert!(!refresh.take_due(at(339)));
            assert!(refresh.take_due(at(340)));
            assert!(!refresh.take_due(at(1_000)));
            refresh.notify(at(1_000));
            assert!(refresh.take_due(at(1_050)));
            refresh.notify(at(1_299));
            assert!(!refresh.take_due(at(1_300)));
            assert!(refresh.take_due(at(1_349)));
            assert!(refresh.take_due(at(1_599)));
            assert!(!refresh.take_due(at(2_000)));
        }

        #[test]
        fn discovery_schedule_retries_bounded_then_backstops() {
            // Backstop deadline is the latest grid tick at or before
            // `from + 5s`: never past the bound, never more than one
            // tick early (exact upper bound), at any phase. Refusal
            // retries keep their exact 250 ms spacing and bounded
            // budget; a backstop pass re-arms the budget.
            fn assert_backstop(schedule: &DiscoverySchedule, from: Instant) {
                let limit = from + DISCOVERY_BACKSTOP;
                assert!(schedule.deadline() <= limit, "backstop extends the bound");
                assert!(
                    limit - schedule.deadline() < HOST_EVENT_FALLBACK,
                    "backstop lands more than one tick early"
                );
                assert_eq!(
                    schedule.grid.at_or_before(schedule.deadline()),
                    schedule.deadline(),
                    "backstop is a grid tick"
                );
            }
            let grid = HostRecoveryGrid::process(Instant::now());
            let start = Instant::now();
            let mut schedule = DiscoverySchedule::new(grid, start);
            // Startup is immediate.
            assert!(schedule.due(start));
            assert!(!schedule.via_retry());
            schedule.begin_pass(start, schedule.via_retry());
            assert_backstop(&schedule, start);
            // Advance scenario: a pass starting exactly on a tick gets
            // the exactly-5s tick.
            let tick = grid.at_or_before(start + HOST_EVENT_FALLBACK);
            schedule.begin_pass(tick, schedule.via_retry());
            assert_eq!(schedule.deadline(), tick + DISCOVERY_BACKSTOP);
            let mut now = tick;
            for _ in 0..DISCOVERY_MAX_RETRIES {
                schedule.note_refused(now);
                assert!(schedule.via_retry());
                now += DISCOVERY_RETRY_INTERVAL;
                assert!(schedule.due(now));
                schedule.begin_pass(now, schedule.via_retry());
                assert_backstop(&schedule, now);
            }
            // Budget spent: another refusal schedules no retry.
            schedule.note_refused(now);
            assert!(!schedule.via_retry());
            assert_backstop(&schedule, now);
            // The backstop pass (at its own deadline) re-arms the budget.
            let at = schedule.deadline();
            assert!(schedule.due(at));
            schedule.begin_pass(at, schedule.via_retry());
            assert_backstop(&schedule, at);
            schedule.note_refused(at);
            assert!(schedule.via_retry());
            assert_eq!(schedule.deadline(), at + DISCOVERY_RETRY_INTERVAL);
        }

        #[test]
        fn every_terminal_requests_owner_reread_and_one_post_body() {
            // Every staged terminal - verified arrival, accepted-with-drift,
            // unproven deadline, `Threw`, or proven refusal - requests the
            // same whole-owner reread: no outcome filtering (the helpers
            // take only `had_terminal`, never a setter or reason), so drift
            // at an unchanged revision cannot miss its reread. The re-armed
            // early body is exactly one one-shot (`post-terminal-reread`):
            // a terminal body schedules it, a terminal-free body clears it,
            // so pending creation receipts observe at worst on the next
            // early body (never indefinitely) with no duplicate timer - the
            // existing scoped owner backstop plus the 250 ms cadence
            // already bound silence, and this one-shot only shortens the
            // post-terminal topology re-read to the next woken body.
            assert!(terminal_settlement_requests_reread(true));
            assert!(!terminal_settlement_requests_reread(false));
            assert!(post_terminal_early_body_due(true));
            assert!(!post_terminal_early_body_due(false));
        }
    }

    #[cfg(test)]
    mod direct_wake_tests {
        use super::*;
        use std::collections::{BTreeMap, VecDeque};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::{Duration, Instant};

        struct StubAx;
        impl crate::runtime_backend::AxBackendFactory for StubAx {
            fn create(
                &self,
                _pid: u32,
            ) -> Result<Box<dyn crate::runtime_backend::AxBackend>, String> {
                Err("test stub creates nothing".to_owned())
            }
        }

        fn test_handle() -> crate::runtime::RuntimeHandle {
            let shared = Arc::new(std::sync::Mutex::new(crate::runtime::Shared {
                config: RuntimeConfig::default(),
                handles_live: 0,
                generation_counter: 0,
                log_counter: 0,
                start: Instant::now(),
                apps: BTreeMap::new(),
                clock: Arc::new(crate::world_sequencer::ObservationClock::new()),
                cursor_ack_seq: 0,
                midflight_hook: std::sync::Mutex::new(None),
                post_accept_hook: std::sync::Mutex::new(None),
                topology: None,
                display_inputs: None,
                select_wake: None,
                main_wake: None,
                topology_revision: 0,
                native_context: None,
                native_publication: None,
                creation_receipt_pending: false,
                native_cell: crate::runtime_shared::NativeContextCell::new(),
                select_actuator: Default::default(),
                select_pending: VecDeque::new(),
                select_busy: false,
                select_claim_pending: false,
                selection_focus_pending: None,
                discarded_focus_feedback: None,
                engine_inbox: None,
                arrival_captures: std::collections::BTreeMap::new(),
                selection_focus_floor_seq: 0,
                close_focus_current: None,
                focus_evidence: None,
                zombies: Vec::new(),
                engine_handle: None,
                input_handle: None,
                logger_handle: None,
                input_thread: None,
                terminal: None,
                admission_closed: false,
                stop_engine: Arc::new(AtomicBool::new(false)),
                stop_input: Arc::new(AtomicBool::new(false)),
                log_tx: None,
                diagnostics: crate::runtime_types::RuntimeDiagnostics::default(),
                log: VecDeque::new(),
                last_desired: Vec::new(),
                test_wake: None,
                test_seq: 0,
                last_geometry_key: None,
                last_presentation: crate::runtime::empty_world_presentation_v4(),
                last_pager_bindings: Vec::new(),
                last_workspace_desires: Vec::new(),
                last_detached_currents: Vec::new(),
                last_reply_revision: 0,
                last_reply_observation_seq: 0,
                last_occupancy_capture: None,
                indicator_capture_seq: 0,
                last_native_creations: Vec::new(),
                last_core_generation: String::new(),
                indicator_revision: 0,
                presentation_style: crate::active_border::PresentationStylePx::default(),
                gesture_settlement: None,
                gesture_settlement_seq: 0,
            }));
            crate::runtime::RuntimeHandle {
                shared: Arc::clone(&shared),
                inbox: Arc::new(crate::runtime_thread::Inbox::new(16)),
                focus_queue: Arc::new(std::sync::Mutex::new(Vec::new())),
                ax_factory: Arc::new(StubAx),
                cursor_gate: Arc::new(crate::cursor_observer::CoreCursorGate::default()),
            }
        }

        #[test]
        fn only_a_called_selector_stages_a_view_receipt() {
            use crate::runtime::{RuntimeHandle, lock_shared};
            use crate::runtime_types::{ClaimedSelect, InputSemanticAction, SelectPhysical};
            use tiler_core::directional::OutputId;
            use tiler_core::world_report::FrameSetter;

            fn completion(
                handle: &RuntimeHandle,
                view_called: bool,
            ) -> crate::select_owner::SelectCompletion {
                let mut claim =
                    ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 });
                claim.operation_id = Some("op-1".to_owned());
                claim.select_target_output = Some("display".to_owned());
                lock_shared(&handle.shared)
                    .select_actuator
                    .authorize_for_test("display", "op-1");
                let permit = handle
                    .select_issue_permit(&claim)
                    .expect("authorized claim");
                // The create press can spend the permit before a later
                // guard blocks the selector itself.
                assert!(permit.mark_issued());
                crate::select_owner::SelectCompletion {
                    operation_id: claim.operation_id,
                    target_output: Some(OutputId("display".to_owned())),
                    target_workspace: Some("2".to_owned()),
                    result: Err(crate::workspace_select::SelectFailure {
                        reason: "selection refused".to_owned(),
                        setter: FrameSetter::Refused,
                        pre: Some(SelectPhysical::Desktop(1)),
                        post: Some(SelectPhysical::Desktop(1)),
                        baseline: Some(SelectPhysical::Desktop(1)),
                        creation: None,
                        attempt_ms: 1,
                        superseded: false,
                    }),
                    proof: None,
                    base: Instant::now(),
                    superseded: false,
                    issue_permit: Some(permit),
                    detached_view: false,
                    view_called,
                }
            }

            let handle = test_handle();
            let no_call = completion(&handle, false);
            assert!(!report_select_completion(&handle, &no_call, false));
            assert!(
                lock_shared(&handle.shared)
                    .select_actuator
                    .terminal_view_receipt()
                    .is_none()
            );
            assert!(
                handle
                    .inbox
                    .try_send_data(crate::runtime_thread::EngineJob::Observation {
                        pid: 9,
                        generation: 1,
                        seq: 1,
                        windows: Vec::new(),
                        focused_wid: None,
                    })
            );
            assert!(matches!(
                handle.inbox.recv(&AtomicBool::new(false)),
                Some(crate::runtime_thread::EngineJob::Observation { pid: 9, .. })
            ));

            let called = completion(&handle, true);
            handle.discard_select_pending();
            assert!(report_select_completion(&handle, &called, false));
            let shared = lock_shared(&handle.shared);
            let row = shared
                .select_actuator
                .terminal_view_receipt()
                .expect("called refusal owed through the session hold");
            assert_eq!(row.operation_id, "op-1");
            assert_eq!(row.disposition, FrameSetter::Refused);
            assert_eq!(
                row.post,
                Some(SelectPhysical::Desktop(1).to_view(&row.target_output))
            );
        }

        /// One active main-loop iteration without parking (the live loop's
        /// non-idle path): service already-ready runloop sources
        /// nonblocking, snapshot the generation, take every sticky flag.
        /// Returns the observed generation plus whether the sticky flag
        /// was set. Never parks, never sleeps.
        fn active_iteration(signal: &crate::ffi::MainWakeSignal, flag: &AtomicBool) -> (u64, bool) {
            crate::ffi::pump_runloop_once(0);
            let seen = signal.generation();
            let taken = flag.swap(false, Ordering::SeqCst);
            (seen, taken)
        }

        fn active_loop_observes_without_parking(signal: &crate::ffi::MainWakeSignal) {
            // Phase 1 — signal-before-work (fully deterministic): three
            // publisher events (flag-set then signal, the production
            // protocol) land before sustained work starts; the next active
            // takes must resolve all three with no park and no sleep.
            let flag = Arc::new(AtomicBool::new(false));
            let base = signal.generation();
            for _ in 0..3 {
                flag.store(true, Ordering::SeqCst);
                signal.signal();
            }
            let mut took = 0u32;
            let mut seen = base;
            for _ in 0..100 {
                let (at, taken) = active_iteration(signal, &flag);
                seen = at;
                if taken {
                    took += 1;
                }
                if seen == base + 3 {
                    break;
                }
            }
            assert_eq!(
                seen,
                base + 3,
                "sustained claim work observes every prior wake without parking"
            );
            assert!(
                (1..=3).contains(&took),
                "coalesced sticky takes observe the burst, got {took}"
            );

            // Phase 2 — signal-during-work (causal handshake, no sleep):
            // the driver publishes one event while this thread stays in
            // sustained active work, then waits for the acknowledgement;
            // the active loop acknowledges through its normal takes. No
            // timing oracle: the 10 s bounds only fail wedged threads,
            // never prove promptness. Snapshot before spawn so the
            // driver's single signal is the only advance past `phase`.
            let phase = signal.generation();
            let ack = Arc::new(AtomicBool::new(false));
            let driver_flag = Arc::clone(&flag);
            let driver_signal = signal.clone();
            let driver_ack = Arc::clone(&ack);
            let driver = std::thread::spawn(move || {
                driver_flag.store(true, Ordering::SeqCst);
                driver_signal.signal();
                let deadline = Instant::now() + Duration::from_secs(10);
                while !driver_ack.load(Ordering::SeqCst) {
                    if Instant::now() >= deadline {
                        panic!("active loop never acknowledged the during-work event");
                    }
                    std::hint::spin_loop();
                }
            });
            let mut acked = false;
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                crate::ffi::pump_runloop_once(0);
                if flag.swap(false, Ordering::SeqCst) {
                    ack.store(true, Ordering::SeqCst);
                    acked = true;
                    break;
                }
                std::hint::spin_loop();
            }
            assert!(
                acked,
                "active loop takes the during-work event without parking"
            );
            let _ = driver.join();
            assert_eq!(
                signal.generation(),
                phase + 1,
                "during-work event advances the wake exactly once"
            );
        }

        #[test]
        fn sustained_claim_work_takes_wake_without_parking() {
            // Real offline source: the installed self-pipe runloop wake on
            // this test thread's runloop (pure CF plus the pipe — no
            // AppKit, no desktop). Sustained claim work services ready
            // sources every iteration and takes every wake without parking.
            let wake = crate::ffi::MainRunloopWake::install_for_test()
                .expect("test wake installs without a desktop");
            active_loop_observes_without_parking(&wake.signal_handle());
            // Fake offline source: the detached generation-only signal
            // (same protocol, no host poke). The same active loop resolves
            // it identically — the sticky flags stay the work truth either
            // way.
            active_loop_observes_without_parking(&crate::ffi::MainWakeSignal::detached());
        }

        fn send_target(op: &str) -> crate::workspace_send_effect::ManagedSendTarget {
            let source = tiler_core::session::DomainKey {
                output: tiler_core::directional::OutputId("macos-display-1".to_owned()),
                workspace: tiler_core::directional::WorkspaceId("space-20".to_owned()),
            };
            crate::workspace_send_effect::ManagedSendTarget::bind(4242, 7, 1, source, 3, 9, op)
                .expect("fixture target binds")
        }

        #[test]
        fn report_send_settle_stages_dedicated_row_only_for_proved_refusal() {
            // The shared staging boundary, observed at the real inbox:
            // `Observed` enqueues exactly one dedicated no-call job under
            // the settle's operation and pinned window with the proved
            // home (never called/view, despite a follow identity riding
            // the settle); a called settle enqueues its legacy member
            // job; `Unknown` enqueues nothing at all.
            use crate::workspace_send_effect::{
                OwnerRefusalObservation, PreCallDisplayRefusal, SendEffectOutcome,
            };
            let handle = test_handle();
            let stop = AtomicBool::new(false);
            let target = send_target("op-9");
            let refusal = PreCallDisplayRefusal::from_observation(
                Some(OwnerRefusalObservation {
                    window: "4242_7".to_owned(),
                    app_generation: 1,
                    space: 20,
                    output: tiler_core::directional::OutputId("macos-display-1".to_owned()),
                }),
                &target,
            );
            assert!(
                matches!(refusal, PreCallDisplayRefusal::Observed(_)),
                "fixture observation proves against the pinned target"
            );
            let mut settle = crate::workspace_send::SendSettle {
                target,
                display: "display-a".to_owned(),
                from: 20,
                follow: true,
                outcome: SendEffectOutcome::RefusedProven,
                setter: tiler_core::world_report::FrameSetter::Refused,
                display_refusal: Some(refusal),
                follow_view_operation: Some("op-9-follow".to_owned()),
                trailing: None,
                pre_member: None,
                post_member: None,
                pre_view: None,
                post_view: None,
                baseline: None,
            };
            handle.report_send_settle(&settle);
            let job = handle
                .inbox
                .recv(&stop)
                .expect("proved refusal enqueues one job");
            assert!(
                matches!(&job, crate::runtime_thread::EngineJob::MemberRefusedBeforeCall { operation_id, window, post_output, post_sid }
                    if operation_id.as_str() == "op-9"
                        && window.as_str() == "4242_7"
                        && post_output.0.as_str() == "macos-display-1"
                        && *post_sid == 20),
                "dedicated no-call job only, never called/view"
            );
            settle.display_refusal = None;
            settle.follow_view_operation = None;
            handle.report_send_settle(&settle);
            let job = handle
                .inbox
                .recv(&stop)
                .expect("called settle enqueues its member job");
            assert!(
                matches!(job, crate::runtime_thread::EngineJob::MemberAttempt { .. }),
                "legacy called row for a called settle"
            );
            settle.display_refusal = Some(PreCallDisplayRefusal::Unknown);
            handle.report_send_settle(&settle);
            assert_eq!(
                handle.inbox.close_and_drain(),
                (0, 0),
                "unknown refusal enqueues no feedback at all"
            );
        }

        #[test]
        fn queued_sends_wait_for_terminal_incorporation_in_fifo_order() {
            use crate::runtime_types::{ClaimedSelect, InputSemanticAction};
            use tiler_core::world_report::FrameSetter;

            let handle = test_handle();
            let signal = crate::ffi::MainWakeSignal::detached();
            crate::runtime::lock_shared(&handle.shared).main_wake = Some(signal.clone());
            let base = signal.generation();
            for (index, op) in [(1, "op-1"), (2, "op-2")] {
                crate::runtime_thread::store_select_claim(
                    &handle.shared,
                    ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                        index,
                        follow: true,
                    }),
                    Some(op),
                );
            }
            assert!(
                signal.generation() > base,
                "queued sends wake the scheduler"
            );
            assert!(body_due(false, handle.take_select_claim_pending()));
            let claim = handle
                .claim_select_for_drain()
                .expect("first send claims the actuator");
            assert_eq!(claim.operation_id.as_deref(), Some("op-1"));
            handle.release_select_after_drain();

            handle.report_send_outcome(
                "op-1",
                Some("macos-display-1"),
                FrameSetter::Refused,
                None,
                None,
                None,
                None,
                None,
                None,
            );
            assert!(
                handle.claim_select_for_drain().is_none(),
                "the terminal row has only been staged"
            );
            crate::runtime::lock_shared(&handle.shared)
                .select_actuator
                .acknowledge_send("op-1");
            let claim = handle
                .claim_select_for_drain()
                .expect("second send claims once the first is incorporated");
            assert_eq!(claim.operation_id.as_deref(), Some("op-2"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(scopes: &[&str]) -> TileRequest {
        TileRequest {
            user_start: true,
            scopes: scopes.iter().map(|s| s.to_string()).collect(),
            seconds: 30,
            input: TileInput::Tap,
            modifier: ProbeModifier::Meta,
            preset: InputPreset::Authentic,
            unscoped: false,
            excluded: Vec::new(),
            log: TileLogLevel::Normal,
            run_dir: None,
            fixture_owned_spaces: Vec::new(),
            fixture_starting_space: None,
            border: ActiveBorderOptions::default(),
            pager_highlight: crate::pager_highlight::PagerHighlightStyle::default(),
            drag: crate::drag_drop::DragOptions::default(),
            indicator: crate::workspace_indicator::IndicatorOptions::default(),
            core_settings: Vec::new(),
            diag_stay: None,
            diag_trailing_click: false,
        }
    }

    fn unscoped_request(seconds: u64, excluded: &[&str]) -> TileRequest {
        TileRequest {
            user_start: true,
            scopes: Vec::new(),
            seconds,
            input: TileInput::Tap,
            modifier: ProbeModifier::Ctrl,
            preset: InputPreset::Authentic,
            unscoped: true,
            excluded: excluded.iter().map(|s| s.to_string()).collect(),
            log: TileLogLevel::Normal,
            run_dir: None,
            fixture_owned_spaces: Vec::new(),
            fixture_starting_space: None,
            border: ActiveBorderOptions::default(),
            pager_highlight: crate::pager_highlight::PagerHighlightStyle::default(),
            drag: crate::drag_drop::DragOptions::default(),
            indicator: crate::workspace_indicator::IndicatorOptions::default(),
            core_settings: Vec::new(),
            diag_stay: None,
            diag_trailing_click: false,
        }
    }

    #[test]
    fn snapshot_user_context_requires_typed_currents() {
        use crate::ffi::{DisplayRect, NsDisplay, SlsDisplayRow, SlsSpaceType};
        let rect = || DisplayRect {
            x: 0.0,
            y: 0.0,
            w: 1440.0,
            h: 900.0,
        };
        let display = NsDisplay {
            cg_id: 1,
            uuid: Some("u1".to_owned()),
            frame: rect(),
            visible: rect(),
            scale: 2.0,
        };
        let row = |current: Option<u64>| SlsDisplayRow {
            identifier: Some("u1".to_owned()),
            spaces: vec![11],
            current,
        };
        let user = |_: u64| Some(SlsSpaceType::User);
        // Raw rows alone are not readable: no rows, or a missing current,
        // leaves admission topology unknown rather than known-empty.
        let no_rows =
            crate::topology::build_snapshot(std::slice::from_ref(&display), &[], Some(true));
        assert_eq!(snapshot_user_context(&no_rows, &user), None);
        let missing = crate::topology::build_snapshot(
            std::slice::from_ref(&display),
            &[row(None)],
            Some(true),
        );
        assert_eq!(snapshot_user_context(&missing, &user), None);
        // Readable user current publishes it.
        let known = crate::topology::build_snapshot(
            std::slice::from_ref(&display),
            &[row(Some(11))],
            Some(true),
        );
        assert_eq!(snapshot_user_context(&known, &user), Some(vec![11]));
        // Readable fullscreen current is a legitimate known-empty user set.
        let fullscreen = |_: u64| Some(SlsSpaceType::Fullscreen);
        assert_eq!(snapshot_user_context(&known, &fullscreen), Some(Vec::new()));
        // Non-user and unreadable current types are unknown, never partial.
        for kind in [SlsSpaceType::System, SlsSpaceType::Other(9)] {
            assert_eq!(
                snapshot_user_context(&known, &|_| Some(kind)),
                None,
                "{kind:?}"
            );
        }
        assert_eq!(snapshot_user_context(&known, &|_| None), None);

        // A type read can fail once without changing the physical snapshot.
        let store = crate::input_eligibility::TopologyContextStore::new();
        let mut poll = crate::topology::TopologyPoll::new();
        assert!(refresh_snapshot_context(&mut poll, &store, &known, &|_| {
            None
        }));
        assert!(!store.known());
        assert!(!refresh_snapshot_context(&mut poll, &store, &known, &user));
        assert!(
            store.known(),
            "the unchanged snapshot recovers typed admission"
        );
        assert_eq!(store.context(), (vec![11], known.revision));
        assert!(!refresh_snapshot_context(
            &mut poll,
            &store,
            &known,
            &|_| { panic!("steady known context needs no type read") }
        ));
    }

    #[test]
    fn log_level_parses_and_defaults_to_normal() {
        assert_eq!(TileLogLevel::parse("normal"), Ok(TileLogLevel::Normal));
        assert_eq!(TileLogLevel::parse("Verbose"), Ok(TileLogLevel::Verbose));
        assert_eq!(TileLogLevel::parse("TRACE"), Ok(TileLogLevel::Trace));
        assert!(TileLogLevel::parse("debug").is_err());
        assert_eq!(TileLogLevel::default(), TileLogLevel::Normal);
        assert_eq!(TileLogLevel::Trace.as_str(), "trace");
        // Heartbeat intervals: normal off, verbose 10 s, trace 2 s.
        assert_eq!(heartbeat_interval(TileLogLevel::Normal), None);
        assert_eq!(
            heartbeat_interval(TileLogLevel::Verbose),
            Some(std::time::Duration::from_secs(10))
        );
        assert_eq!(
            heartbeat_interval(TileLogLevel::Trace),
            Some(std::time::Duration::from_secs(2))
        );
    }

    #[test]
    fn heartbeat_state_detects_every_printed_counter_move() {
        // Change-only gate: identical snapshots stay quiet, any printed
        // counter move (including one input forward) reprints. Verbose and
        // trace arms never compare equal (trace carries the input pair).
        let base = HeartbeatState {
            launched: 40,
            terminated: 0,
            topo_updates: 1,
            topo_failures: 0,
            lock_stops: 0,
            secure_seen: 0,
            input: Some((0, 0)),
        };
        assert_eq!(base, base);
        let mut moved = base;
        moved.input = Some((1, 1));
        assert_ne!(base, moved);
        for distinct in [
            HeartbeatState {
                launched: 41,
                ..base
            },
            HeartbeatState {
                terminated: 1,
                ..base
            },
            HeartbeatState {
                topo_updates: 2,
                ..base
            },
            HeartbeatState {
                topo_failures: 1,
                ..base
            },
            HeartbeatState {
                lock_stops: 1,
                ..base
            },
            HeartbeatState {
                secure_seen: 1,
                ..base
            },
            HeartbeatState {
                input: None,
                ..base
            },
            HeartbeatState {
                input: Some((0, 1)),
                ..base
            },
        ] {
            assert_ne!(base, distinct, "{distinct:?} must reprint");
        }
    }

    #[test]
    fn input_mode_parses_exactly() {
        assert_eq!(TileInput::parse("tap"), Ok(TileInput::Tap));
        assert_eq!(TileInput::parse("off"), Ok(TileInput::Off));
        assert!(TileInput::parse("auto").is_err());
        assert!(TileInput::parse("").is_err());
        // Carbon stays unparsed (no register probe, no product selection).
        assert!(TileInput::parse("carbon").is_err());
        assert_eq!(TileInput::default(), TileInput::Tap);
    }

    #[test]
    fn validation_requires_start_scope_and_finite_lifetime() {
        // Missing start flag refuses.
        let mut r = request(&["com.apple.TextEdit"]);
        r.user_start = false;
        assert!(r.validate().is_err());
        // Empty scope refuses.
        assert!(request(&[]).validate().is_err());
        // Unbounded lifetimes refuse (zero and over the probe max).
        let mut r = request(&["com.apple.TextEdit"]);
        r.seconds = 0;
        assert!(r.validate().is_err());
        r.seconds = MAX_TILE_SECONDS + 1;
        assert!(r.validate().is_err());
        r.seconds = MAX_TILE_SECONDS;
        assert!(r.validate().is_ok());
        // Named everyday scopes validate.
        assert!(
            request(&["com.apple.TextEdit", "com.apple.Calculator"])
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn startup_performs_no_desktop_holder_mutation() {
        // Explicit Apply only: startup must not ensure, read, or write
        // Desktop-N holders under any preset. Holder mutation lives
        // behind the explicit `spaces-desktop-apply` CLI; sends still
        // refuse at the per-drain holder leg. Scope to the production
        // section so this test's own literals cannot self-match.
        let source = include_str!("tile.rs");
        let production = source.split("#[cfg(test)]").next().unwrap_or(source);
        for forbidden in ["apply_with_store", "canonical_preimage_path", "LiveStore"] {
            assert!(
                !production.contains(forbidden),
                "startup must not touch desktop holders ({forbidden})"
            );
        }
        assert!(
            production.contains("LiveSendController")
                && production.contains("format_send_readiness_line"),
            "per-drain send path and readiness line stay"
        );
    }

    #[test]
    fn validation_rejects_ghostty_case_variants_and_own_bundle() {
        for scope in [
            "com.mitchellh.ghostty",
            "COM.MITCHELLH.GHOSTTY",
            "com.mitchellh.ghostty-beta",
            crate::BUNDLE_ID,
            "",
        ] {
            assert!(request(&[scope]).validate().is_err(), "{scope}");
        }
    }

    #[test]
    fn diag_stay_binding_carries_fixed_shift_alt_digit_stay() {
        // Fixed diagnostic shape: Desktop 1 and 2 only, digit keycode with
        // the Shift+Alt arms, stay (follow: false) action. Everything else
        // has no binding.
        for index in [1u8, 2] {
            let binding = diag_stay_binding(index).unwrap();
            assert_eq!(
                binding.key_code,
                crate::desktop_shortcuts::desktop_digit_keycode(u32::from(index)).unwrap(),
                "index {index}"
            );
            assert!((binding.shift, binding.alt, binding.aux) == (true, true, false));
            assert_eq!(
                binding.action,
                crate::runtime_types::InputSemanticAction::WorkspaceSend {
                    index,
                    follow: false
                },
                "index {index}"
            );
            assert!(binding.validate().is_ok());
        }
        for index in [0u8, 3, 9, 10, 255] {
            assert!(diag_stay_binding(index).is_none(), "index {index}");
        }
    }

    #[test]
    fn diag_stay_chord_is_duplicate_free_in_effective_catalogue() {
        // The Shift+Alt+digit shape shares no effective chord with the
        // product table: digits only carry the plain select and Shifted
        // send shapes. Pinned under both presets for the Ctrl role (the
        // live harness role), and the config validator admits the combined
        // table.
        for preset in [InputPreset::Authentic, InputPreset::Compatible] {
            let catalogue = crate::input_policy::effective_bindings(
                preset,
                ProbeModifier::Ctrl,
                &product_catalogue(),
            );
            for index in [1u8, 2] {
                let binding = diag_stay_binding(index).unwrap();
                let want =
                    crate::workspace_input::effective_flags_for(ProbeModifier::Ctrl, &binding);
                assert!(
                    !catalogue.iter().any(|existing| {
                        existing.key_code == binding.key_code
                            && crate::workspace_input::effective_flags_for(
                                ProbeModifier::Ctrl,
                                existing,
                            ) == want
                    }),
                    "{preset:?} index {index}"
                );
                let mut combined = catalogue.clone();
                combined.push(binding);
                assert!(
                    crate::runtime_types::RuntimeConfig {
                        tile_bindings: Some(combined),
                        ..crate::runtime_types::RuntimeConfig::default()
                    }
                    .validate()
                    .is_ok(),
                    "{preset:?} index {index}"
                );
            }
        }
        // The Alt Ctrl-role collapses the Shift arm onto the send shape
        // (same key, same effective flags): the validator refuses there, so
        // the harness stays on roles where the chord is provably free.
        let (alt_base, _) = crate::input::cg_flag_bits(ProbeModifier::Alt);
        let diag_flags =
            alt_base | crate::native_input::CG_SHIFT_BIT | crate::native_input::CG_ALT_BIT;
        let send_flags = alt_base | crate::native_input::CG_SHIFT_BIT;
        assert_eq!(
            diag_flags, send_flags,
            "Alt-role collapse documents the refusal"
        );
    }

    #[test]
    fn diag_stay_validate_gates_textedit_tap_only() {
        // Valid harness: TextEdit-only scoped tap run with a finite
        // lifetime under the Ctrl role.
        let mut r = request(&["com.apple.TextEdit"]);
        r.modifier = ProbeModifier::Ctrl;
        r.diag_stay = Some(2);
        assert!(r.validate().is_ok());
        // Index 1 validates too (the inverse leg); anything else refuses.
        r.diag_stay = Some(1);
        assert!(r.validate().is_ok());
        for index in [0u8, 3, 9] {
            r.diag_stay = Some(index);
            assert!(r.validate().is_err(), "index {index}");
        }
        // Non-tap routes refuse (no off-route injection).
        r.diag_stay = Some(2);
        r.input = TileInput::Off;
        assert!(r.validate().is_err());
        r.input = TileInput::Tap;
        // Unscoped refuses (no ordinary-app input authority).
        r.unscoped = true;
        assert!(r.validate().is_err());
        r.unscoped = false;
        // Non-TextEdit and multi scopes refuse (TextEdit-only).
        r.scopes = vec!["com.apple.Calculator".to_owned()];
        assert!(r.validate().is_err());
        r.scopes = vec![
            "com.apple.TextEdit".to_owned(),
            "com.apple.Calculator".to_owned(),
        ];
        assert!(r.validate().is_err());
        r.scopes = vec!["com.apple.TextEdit".to_owned()];
        assert!(r.validate().is_ok());
        // The Alt Ctrl-role collides with the send shape (same effective
        // flags): refused as a duplicate, never silently rebound.
        r.modifier = ProbeModifier::Alt;
        assert!(r.validate().is_err());
        r.modifier = ProbeModifier::Ctrl;
        assert!(r.validate().is_ok());
        // Absent injection leaves every existing validation unchanged.
        r.diag_stay = None;
        assert!(r.validate().is_ok());
    }

    #[test]
    fn diag_trailing_click_validate_gates_textedit_tap_only() {
        // Valid harness: TextEdit-only scoped tap run with a finite
        // lifetime (no chord involved, so any preset/modifier validates).
        let mut r = request(&["com.apple.TextEdit"]);
        r.diag_trailing_click = true;
        assert!(r.validate().is_ok());
        // Non-tap routes refuse (no off-route injection).
        r.input = TileInput::Off;
        assert!(r.validate().is_err());
        r.input = TileInput::Tap;
        // Unscoped refuses (no ordinary-app input authority).
        r.unscoped = true;
        assert!(r.validate().is_err());
        r.unscoped = false;
        // Non-TextEdit and multi scopes refuse (TextEdit-only).
        r.scopes = vec!["com.apple.Calculator".to_owned()];
        assert!(r.validate().is_err());
        r.scopes = vec![
            "com.apple.TextEdit".to_owned(),
            "com.apple.Calculator".to_owned(),
        ];
        assert!(r.validate().is_err());
        r.scopes = vec!["com.apple.TextEdit".to_owned()];
        assert!(r.validate().is_ok());
        // Absent injection leaves every existing validation unchanged.
        r.diag_trailing_click = false;
        assert!(r.validate().is_ok());
    }

    #[test]
    fn unscoped_validates_without_scope_and_admits_ghostty_shape() {
        // No allowlist needed; Ghostty-shaped scopes are meaningless here
        // (unscoped admits Ghostty by rule) and --scope is refused.
        let r = unscoped_request(30, &[]);
        assert!(r.validate().is_ok());
        assert!(!r.is_unbounded());
        assert_eq!(r.selection(), TileScope::Unscoped { excluded: vec![] });
        // --scope with --unscoped refuses (scoped stays allowlist-only).
        let mut both = unscoped_request(30, &[]);
        both.scopes = vec!["com.apple.TextEdit".to_owned()];
        assert!(both.validate().is_err());
        // --exclude without --unscoped refuses.
        let mut excluded_scoped = request(&["com.apple.TextEdit"]);
        excluded_scoped.excluded = vec!["com.example.skip".to_owned()];
        assert!(excluded_scoped.validate().is_err());
        // Unscoped exclusions validate; empty entries refuse.
        assert!(
            unscoped_request(30, &["com.example.skip"])
                .validate()
                .is_ok()
        );
        let mut empty_exclusion = unscoped_request(30, &[]);
        empty_exclusion.excluded = vec![String::new()];
        assert!(empty_exclusion.validate().is_err());
        // Unscoped lifetimes: 0 means unbounded, over-max refuses.
        assert!(unscoped_request(0, &[]).validate().is_ok());
        assert!(unscoped_request(0, &[]).is_unbounded());
        let mut over = unscoped_request(MAX_TILE_SECONDS + 1, &[]);
        assert!(over.validate().is_err());
        over.seconds = MAX_TILE_SECONDS;
        assert!(over.validate().is_ok());
        assert!(!over.is_unbounded());
        // Scoped stays finite: 0 refuses there.
        let mut scoped_zero = request(&["com.apple.TextEdit"]);
        scoped_zero.seconds = 0;
        assert!(scoped_zero.validate().is_err());
    }

    #[test]
    fn unscoped_outcome_carries_mode_and_exclusions() {
        let outcome = TileOutcome::refused(
            &unscoped_request(0, &["com.example.skip"]),
            "locked".to_owned(),
        );
        assert_eq!(outcome.mode, "unscoped");
        assert!(outcome.unbounded);
        assert_eq!(outcome.excluded, vec!["com.example.skip"]);
        let scoped = TileOutcome::refused(&request(&["com.apple.TextEdit"]), "locked".to_owned());
        assert_eq!(scoped.mode, "scoped");
        assert!(!scoped.unbounded);
        assert!(scoped.excluded.is_empty());
        // Refusals are never clean; the clean flag serializes for the
        // launcher to parse (stderr volume never decides).
        assert!(!outcome.shutdown_clean);
        let body = serde_json::to_string(&outcome).unwrap();
        assert!(body.contains("\"shutdown_clean\":false"));
    }

    #[test]
    fn fixture_gate_validates_exact_scope_only_with_harness_run_dir() {
        use crate::fixture_gate::FIXTURE_TEST_SCOPE;
        // Absent gate: every existing validation unchanged (normal product).
        assert!(request(&["com.apple.TextEdit"]).validate().is_ok());
        assert!(unscoped_request(30, &[]).validate().is_ok());
        // Exact harness configuration validates.
        let mut r = request(&[FIXTURE_TEST_SCOPE]);
        r.run_dir = Some("/tmp/fixture-run".to_owned());
        r.fixture_owned_spaces = vec![101, 102];
        r.fixture_starting_space = Some(11);
        assert!(r.validate().is_ok());
        // Starting without owned still refuses (empty set never widens).
        r.fixture_owned_spaces.clear();
        assert!(r.validate().is_err());
        r.fixture_owned_spaces = vec![101];
        // Wrong scope refuses.
        r.scopes = vec!["com.apple.TextEdit".to_owned()];
        assert!(r.validate().is_err());
        r.scopes = vec![FIXTURE_TEST_SCOPE.to_owned()];
        assert!(r.validate().is_ok());
        // Unscoped refuses.
        r.unscoped = true;
        assert!(r.validate().is_err());
        r.unscoped = false;
        // Missing run dir refuses.
        r.run_dir = None;
        assert!(r.validate().is_err());
        r.run_dir = Some(String::new());
        assert!(r.validate().is_err());
        r.run_dir = Some("/tmp/fixture-run".to_owned());
        assert!(r.validate().is_ok());
        // Zero SIDs refuse.
        r.fixture_owned_spaces = vec![0];
        assert!(r.validate().is_err());
    }

    #[test]
    fn run_dir_validates_and_persists_terminal_outcomes() {
        // Empty run dirs refuse at validation.
        let mut r = unscoped_request(30, &[]);
        r.run_dir = Some(String::new());
        assert!(r.validate().is_err());
        // A present directory round-trips the terminal body; absent dirs
        // and `None` never fail.
        let dir = std::env::temp_dir().join(format!("omnitiler-test-run-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        let dir_str = dir.to_string_lossy().into_owned();
        let mut r = unscoped_request(30, &[]);
        r.run_dir = Some(dir_str.clone());
        assert!(r.validate().is_ok());
        let body = serde_json::to_string(&TileOutcome::refused(&r, "locked".to_owned())).unwrap();
        write_run_outcome(&r.run_dir, &body);
        let read_back = std::fs::read_to_string(dir.join("outcome.json")).expect("outcome written");
        assert_eq!(read_back, body);
        std::fs::remove_dir_all(&dir).expect("fixture cleanup");
        // Missing directories skip silently (stdout stays primary).
        write_run_outcome(
            &Some("/nonexistent-omnitiler-run-dir-xyz".to_owned()),
            &body,
        );
        write_run_outcome(&None, &body);
    }

    #[test]
    fn launchable_never_admits_unknown_or_refused() {
        let scope = AppScope {
            allowed: vec!["com.apple.TextEdit".to_owned()],
        };
        assert!(launchable(&scope, 4242, "com.apple.TextEdit"));
        assert!(!launchable(&scope, 4242, ""), "unknown bundle never writer");
        assert!(!launchable(&scope, 4242, "com.apple.Calculator"));
        assert!(!launchable(&scope, 4242, "com.mitchellh.ghostty"));
        assert!(!launchable(&scope, 4242, crate::BUNDLE_ID));
        assert!(!launchable(&scope, 0, "com.apple.TextEdit"));
        assert!(!launchable(&scope, 1, "com.apple.TextEdit"));
        assert!(!launchable(
            &scope,
            std::process::id(),
            "com.apple.TextEdit"
        ));
    }

    #[test]
    fn refused_outcome_serializes_with_reason() {
        let outcome = TileOutcome::refused(&request(&["com.apple.TextEdit"]), "locked".to_owned());
        let body = serde_json::to_string(&outcome).unwrap();
        assert!(body.contains("\"outcome\":\"refused\""));
        assert!(body.contains("locked"));
    }

    #[test]
    fn refused_outcome_carries_empty_complete_identity_tally() {
        // No runtime started, so no per-worker binding could refuse; the
        // terminal schema still carries the tally as complete and empty.
        let outcome = TileOutcome::refused(&request(&["com.apple.TextEdit"]), "locked".to_owned());
        assert!(outcome.identity_refusals.is_empty());
        assert!(outcome.identity_refusals_complete);
        let body = serde_json::to_string(&outcome).unwrap();
        assert!(body.contains("\"identity_refusals\":[]"));
        assert!(body.contains("\"identity_refusals_complete\":true"));
    }

    #[test]
    fn unclean_select_drain_retains_every_owned_sid_without_cleanup() {
        // Decision path with real lifecycle ownership (never a fake
        // cleaner/effect): an unclean drain - the owner still live, e.g. a
        // hung MC-create owner that may still actuate - retains every owned
        // SID as explicit residue so the shutdown path skips ALL cleanup
        // effects; a clean drain proceeds to the preexisting cleanup loop.
        let mut lifecycle = crate::workspace_select::TrailingLifecycle::new(&[1001, 1002]);
        lifecycle.adopt_created(2001).expect("adopt");
        lifecycle.adopt_created(2002).expect("adopt");
        let owned = lifecycle.owned().to_vec();
        assert_eq!(owned, vec![2001, 2002]);
        let residue = trailing_cleanup_decision(
            Some("select owner still live at the drain bound; lane retained"),
            &owned,
        )
        .expect("unclean drain skips effects");
        assert_eq!(residue.len(), 2);
        for (sid, line) in owned.iter().zip(residue.iter()) {
            assert!(line.contains(&format!("sid={sid}")), "{line}");
            assert!(line.contains("retained without removal"), "{line}");
        }
        // Nothing released, nothing adopted: ownership untouched.
        assert_eq!(lifecycle.owned(), &[2001, 2002]);
        assert!(trailing_cleanup_decision(None, &owned).is_none());
        assert!(trailing_cleanup_decision(None, &[]).is_none());
    }

    /// Production segment assembly carries the pager miniatures resolved
    /// through the exact tick path (presentation plus bindings, highlight,
    /// live accent) with the render-time click bindings intact. macOS-only:
    /// `SegmentRow` carries AppKit images (passed as `None` here, so no
    /// AppKit runs). Disconnecting `push_native` from the pager path
    /// changes this output and fails this test.
    #[cfg(target_os = "macos")]
    #[test]
    fn indicator_segments_carry_pager_miniatures_with_click_bindings() {
        use crate::pager::{indicator_miniatures, pager_bindings_for, resolve_highlight};
        use crate::workspace_indicator::{
            IndicatorDriver, IndicatorMode, SpaceOccupancy, project_indicator, segment_column_width,
        };
        use tiler_core::directional::{OutputId, WindowId};
        use tiler_core::world_engine::WorldOutcome;
        use tiler_core::world_report::{
            NativeObservation, NativeOccupancy, NativeWorkspaceFact, PresentationIngressV4,
            PresentationPagerFrameV4, PresentationRowV4, ScreenReport, WORLD_CONTRACT_VERSION,
            WindowFact, WorldReportV4,
        };
        // Host-owned admission through the real engine: two Spaces, focus
        // on the first.
        fn rect(x: i32, y: i32, w: i32, h: i32) -> tiler_core::geometry::Rect {
            tiler_core::geometry::Rect { x, y, w, h }
        }
        fn fact(window: &str, native_ws: &str, x: i32) -> WindowFact {
            WindowFact {
                window: WindowId(window.to_owned()),
                output: Some(OutputId("out-a".to_owned())),
                rect: Some(rect(x, 0, 40, 90)),
                fullscreen: Some(false),
                maximized: Some(false),
                sticky: Some(false),
                hints: Some(tiler_core::size_hints::WindowSizeHints::none()),
                minimized: Some(false),
                native_workspace: NativeWorkspaceFact::Value(native_ws.to_owned()),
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
                executable: Some("synthetic.exe".to_owned()),
                process_id: Some("foreign-pid".to_owned()),
                class: Some("Synthetic".to_owned()),
                title: None,
                window_type: Some(tiler_core::world_report::WindowType::Normal),
                activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
                layer: Some(0),
                shell_surface: None,
                fullscreen_owner: None,
                fullscreen_exitable: None,
                suppression_available: None,
                detached_surface: None,
                home_seed: None,
                visibility: tiler_core::world_report::VisibilityFact {
                    visible: Some(true),
                    suppression_owned: None,
                },
            }
        }
        fn ingress(token: &str) -> PresentationIngressV4 {
            PresentationIngressV4 {
                foreground: token.to_owned(),
                foreground_minimized: Some(false),
                foreground_maximized: Some(false),
                foreground_fullscreen: Some(false),
                foreground_host_hidden: Some(false),
                foreground_hidden_workspace: Some(false),
                foreground_frame: Some(rect(0, 0, 40, 90)),
                chord_held: false,
                move_window: String::new(),
                pager_order: Vec::new(),
                pager_frames: Vec::new(),
                witness: None,
                foreground_out: None,
            }
        }
        fn host_report(seq: u64, focused: &str, ingress: PresentationIngressV4) -> WorldReportV4 {
            let windows = vec![fact("win-a", "space-1", 0), fact("win-b", "space-2", 100)];
            let mut pager_frames = Vec::new();
            let mut pager_order = Vec::new();
            for w in &windows {
                pager_frames.push(PresentationPagerFrameV4 {
                    window: w.window.clone(),
                    live: w.rect,
                });
                pager_order.push(w.window.clone());
            }
            let mut presentation = ingress;
            presentation.pager_frames = pager_frames;
            presentation.pager_order = pager_order;
            WorldReportV4 {
                contract_version: WORLD_CONTRACT_VERSION,
                adapter_incarnation: "adapter-1".to_owned(),
                core_generation: "gen-1".to_owned(),
                observation_seq: seq,
                request_seq: seq,
                request_id: format!("req-{seq}"),
                command_seq: None,
                command: None,
                screens: vec![ScreenReport {
                    output: OutputId("out-a".to_owned()),
                    full_rect: Some(rect(0, 0, 800, 600)),
                    work_area: Some(rect(0, 0, 800, 560)),
                    complete: true,
                    scale: 1.0,
                    identity: tiler_core::world_report::OutputIdentity::unknown(),
                }],
                held_screens: Vec::new(),
                windows,
                held_windows: Vec::new(),
                closed: vec![],
                native: vec![NativeObservation {
                    output: OutputId("out-a".to_owned()),
                    native_order: vec!["space-1".to_owned(), "space-2".to_owned()],
                    current_native: Some("space-1".to_owned()),
                    current_known: true,
                    detached_current: None,
                    occupancy: vec![
                        NativeOccupancy {
                            native: "space-1".to_owned(),
                            count: None,
                        },
                        NativeOccupancy {
                            native: "space-2".to_owned(),
                            count: None,
                        },
                    ],
                }],
                held_native: Vec::new(),
                cursor: None,
                cursor_hit: None,
                focused_global: focused.to_owned(),
                foreground_known: !focused.is_empty(),
                focus_changes: None,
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
                visibility_attempts: Vec::new(),
                creation_attempts: Vec::new(),
                held_attempts: Vec::new(),
                state_attempts: Vec::new(),
                focus_feedback: Vec::new(),
                presentation: PresentationRowV4::Valid(presentation),
                intent_records: Vec::new(),
                renderer_input: None,
                pointer_activity: None,
                warp_spent: None,
            }
        }
        let mut engine =
            tiler_core::world_engine::WorldEngine::new_test_host_owned("gen-1", "adapter-1")
                .expect("bound host engine");
        for seq in 1..=3u64 {
            match tiler_protocol::world_admission::handle_report_checked(
                &mut engine,
                &host_report(seq, "win-a", ingress("win-a")),
                &[],
            )
            .outcome
            {
                WorldOutcome::Accepted(_) => {}
                other => panic!("expected accepted, got {other:?}"),
            }
        }
        let reply = match tiler_protocol::world_admission::handle_report_checked(
            &mut engine,
            &host_report(4, "win-a", ingress("win-a")),
            &[],
        )
        .outcome
        {
            WorldOutcome::Accepted(reply) => reply,
            other => panic!("expected accepted, got {other:?}"),
        };
        // Bindings through the production mapper (current AND hidden).
        let bindings = pager_bindings_for(
            &[
                ("out-a".to_owned(), "space-1".to_owned()),
                ("out-a".to_owned(), "space-2".to_owned()),
            ],
            &reply.workspaces,
        );
        assert_eq!(bindings.len(), 2);
        // Highlight through the production settings resolver: explicit CLI
        // colour, theme on (live accent applies).
        let style = crate::dev_selection::resolve_pager_highlight_config(
            &crate::dev_selection::PagerHighlightCli {
                color: Some("#bd93f9".to_owned()),
                use_theme: None,
            },
            None,
        )
        .expect("resolves");
        let accent = Some(crate::active_border::SystemAccent {
            color: (0xaa, 0xbb, 0xcc),
            alpha: 0xC4,
        });
        let highlight = resolve_highlight(&style, accent);
        assert_eq!(highlight, (0xaa, 0xbb, 0xcc));
        // Pager rows through the exact tick function in the shared column
        // width, then applied through the production driver.
        let band_w = segment_column_width(false, false);
        let band_h = crate::workspace_indicator::MINIATURE_BAND_H;
        let pager: Vec<(usize, Vec<crate::pager::MiniatureDraw>)> = [1usize, 2usize]
            .iter()
            .map(|sid| {
                (
                    *sid,
                    indicator_miniatures(
                        &reply.presentation,
                        &bindings,
                        u64::try_from(*sid).expect("test position fits"),
                        highlight,
                        band_w,
                        band_h,
                    ),
                )
            })
            .collect();
        assert_eq!(pager[0].1.len(), 1);
        assert!(pager[0].1[0].focused);
        assert_eq!(pager[1].1.len(), 1);
        assert!(!pager[1].1[0].focused);
        let projection = project_indicator(
            &[1, 2],
            1,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Occupied,
            &|_| None,
        )
        .expect("provable row projects");
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        assert_eq!(
            driver.apply(projection, None, pager, 9, 3, accent),
            crate::workspace_indicator::DriverApply::Applied(1)
        );
        // Segment assembly through the exact function `push_native` calls:
        // miniatures ride by native SID, click bindings stay intact, and a
        // highlight-colour change would repaint without touching clicks.
        let icons: Vec<Option<objc2::rc::Retained<objc2_app_kit::NSImage>>> = vec![None, None];
        let rows = super::native::assemble_segment_rows(
            driver.last().expect("render").rows.as_slice(),
            None,
            driver.last_pager(),
            &icons,
            driver.generation(),
            9,
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].position, 1);
        assert_eq!(rows[0].miniatures.len(), 1);
        assert!(rows[0].miniatures[0].focused);
        assert_eq!(rows[0].miniatures[0].border, highlight);
        assert_eq!(rows[1].miniatures.len(), 1);
        assert!(!rows[1].miniatures[0].focused);
        for row in &rows {
            assert_eq!(
                row.click,
                crate::workspace_indicator::IndicatorClick {
                    kind: crate::workspace_indicator::IndicatorClickKind::Numbered,
                    position: row.position,
                    expected_sid: row.position as u64,
                    ui_generation: 1,
                    topology_revision: 9,
                }
            );
        }
    }

    /// Grouped renders split adjacent display groups with exactly one
    /// non-interactive separator (never a leading/trailing one) and a
    /// single group renders exactly like today. Baseline assembly returns
    /// one segment per row only, so this grouped shape fails until the
    /// grouped projection/assembly lands.
    #[cfg(target_os = "macos")]
    #[test]
    fn indicator_segments_separate_display_groups_only() {
        use crate::workspace_indicator::{CoreRowTarget, IndicatorRow, SpaceOccupancy};
        fn row(position: usize, output: &str, workspace: &str, current: bool) -> IndicatorRow {
            IndicatorRow {
                position,
                ordinal: position,
                sid: position as u64,
                current,
                detached_current: false,
                occupancy: SpaceOccupancy::Occupied,
                selectable: true,
                representative: None,
                core: Some(CoreRowTarget {
                    output: output.to_owned(),
                    workspace: workspace.to_owned(),
                    native_binding: Some(format!("space-{position}")),
                    spare: false,
                }),
                fullscreen: None,
            }
        }
        let rows = vec![
            row(1, "macos-display-1", "ws-a", true),
            row(2, "macos-display-1", "ws-b", false),
            row(3, "macos-display-2", "ws-c", true),
            row(4, "macos-display-2", "ws-d", false),
        ];
        let icons: Vec<Option<objc2::rc::Retained<objc2_app_kit::NSImage>>> = vec![None; 4];
        let segments = super::native::assemble_segment_rows(&rows, None, &[], &icons, 5, 7);
        assert_eq!(
            segments.len(),
            rows.len() + 1,
            "one separator between two groups"
        );
        let separators = segments
            .iter()
            .filter(|segment| segment.position == 0)
            .count();
        assert_eq!(separators, 1, "exactly one group separator");
        assert_eq!(segments[2].position, 0, "separator sits between groups");
        assert!(!segments[2].enabled, "a separator never dispatches");
        assert!(
            segments[2].miniatures.is_empty(),
            "a separator paints no miniatures"
        );
        // The group members keep their own ordinals and current marks.
        assert_eq!(segments[0].position, 1);
        assert!(segments[0].current);
        assert_eq!(segments[3].position, 3);
        assert!(segments[3].current, "each group marks its own current");
        // Single group: no separator at all (current rendering).
        let single = super::native::assemble_segment_rows(&rows[..2], None, &[], &icons[..2], 5, 7);
        assert_eq!(single.len(), 2);
        assert!(single.iter().all(|segment| segment.position > 0));
    }

    fn toggle_drain_driver() -> crate::workspace_indicator::IndicatorDriver {
        use crate::workspace_indicator::{IndicatorDriver, IndicatorMode, SpaceOccupancy};
        let projection = crate::workspace_indicator::project_indicator(
            &[1, 2],
            1,
            1,
            IndicatorMode::All,
            &|_| SpaceOccupancy::Empty,
            &|_| None,
        )
        .expect("provable row projects");
        let mut driver = IndicatorDriver::new(IndicatorMode::All);
        assert_eq!(
            driver.apply(projection, None, Vec::new(), 9, 0, None),
            crate::workspace_indicator::DriverApply::Applied(1)
        );
        driver
    }

    #[test]
    fn drain_toggle_clicks_counts_one_acceptance_per_click() {
        use crate::workspace_indicator::IndicatorToggleClick;
        let (tx, rx) = std::sync::mpsc::channel();
        let mut driver = toggle_drain_driver();
        tx.send(IndicatorToggleClick { ui_generation: 1 })
            .expect("channel live");
        let mut calls = 0;
        let mut submit = |action: crate::runtime_types::InputSemanticAction| {
            calls += 1;
            assert_eq!(
                action,
                crate::runtime_types::InputSemanticAction::IndicatorToggleWorkspaceTiling
            );
            true
        };
        let generation = driver.generation();
        let verdicts = super::drain_toggle_clicks(&mut driver, &rx, generation, &mut submit);
        assert_eq!(verdicts, (1, 0), "one queued click, one acceptance");
        assert_eq!(calls, 1, "the submit lane is touched exactly once");
        assert_eq!(
            driver.toggles(),
            1,
            "one accepted click must count exactly once (never double)"
        );
    }

    #[test]
    fn drain_toggle_clicks_counts_refused_submissions_as_neither() {
        use crate::workspace_indicator::IndicatorToggleClick;
        let (tx, rx) = std::sync::mpsc::channel();
        let mut driver = toggle_drain_driver();
        tx.send(IndicatorToggleClick { ui_generation: 1 })
            .expect("channel live");
        let mut calls = 0;
        let mut submit = |_action: crate::runtime_types::InputSemanticAction| {
            calls += 1;
            false
        };
        let generation = driver.generation();
        let verdicts = super::drain_toggle_clicks(&mut driver, &rx, generation, &mut submit);
        assert_eq!(verdicts, (0, 0), "a refusal is neither accepted nor stale");
        assert_eq!(calls, 1);
        assert_eq!(driver.toggles(), 0);
    }

    #[test]
    fn drain_toggle_clicks_discards_stale_generation_without_submitting() {
        use crate::workspace_indicator::IndicatorToggleClick;
        let (tx, rx) = std::sync::mpsc::channel();
        let mut driver = toggle_drain_driver();
        // Render generation is 1; a click rendered at 0 predates it.
        tx.send(IndicatorToggleClick { ui_generation: 0 })
            .expect("channel live");
        let mut calls = 0;
        let mut submit = |_action: crate::runtime_types::InputSemanticAction| {
            calls += 1;
            true
        };
        let generation = driver.generation();
        let verdicts = super::drain_toggle_clicks(&mut driver, &rx, generation, &mut submit);
        assert_eq!(verdicts, (0, 1), "stale clicks discard, never submit");
        assert_eq!(calls, 0, "the submit lane is never touched");
        assert_eq!(driver.toggles(), 0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn core_spare_segment_renders_ordinal_with_id_miniatures() {
        use crate::pager::indicator_miniatures_for_id;
        use crate::workspace_indicator::{CoreRowTarget, IndicatorRow, SpaceOccupancy};
        use tiler_core::directional::{OutputId, WindowId};
        use tiler_core::world_engine::WorldOutcome;
        use tiler_core::world_report::{
            NativeWorkspaceFact, PresentationIngressV4, PresentationPagerFrameV4,
            PresentationRowV4, ScreenReport, WORLD_CONTRACT_VERSION, WindowFact, WorldReportV4,
        };
        fn rect(x: i32, y: i32, w: i32, h: i32) -> tiler_core::geometry::Rect {
            tiler_core::geometry::Rect { x, y, w, h }
        }
        // Core reply with one ordinary plus one trailing spare workspace.
        let mut engine =
            tiler_core::world_engine::WorldEngine::new_test_host_owned("gen-9", "adapter-1")
                .expect("bound host engine");
        fn v4_fact() -> WindowFact {
            WindowFact {
                window: WindowId("win-a".to_owned()),
                output: Some(OutputId("out-a".to_owned())),
                rect: Some(rect(0, 0, 40, 90)),
                fullscreen: Some(false),
                maximized: Some(false),
                sticky: Some(false),
                hints: Some(tiler_core::size_hints::WindowSizeHints::none()),
                minimized: Some(false),
                native_workspace: NativeWorkspaceFact::Value("space-1".to_owned()),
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
                executable: Some("synthetic.exe".to_owned()),
                process_id: Some("foreign-pid".to_owned()),
                class: Some("Synthetic".to_owned()),
                title: None,
                window_type: Some(tiler_core::world_report::WindowType::Normal),
                activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
                layer: Some(0),
                shell_surface: None,
                fullscreen_owner: None,
                fullscreen_exitable: None,
                suppression_available: None,
                detached_surface: None,
                home_seed: None,
                visibility: tiler_core::world_report::VisibilityFact {
                    visible: Some(true),
                    suppression_owned: None,
                },
            }
        }
        fn v4_ingress() -> PresentationIngressV4 {
            PresentationIngressV4 {
                foreground: "win-a".to_owned(),
                foreground_minimized: Some(false),
                foreground_maximized: Some(false),
                foreground_fullscreen: Some(false),
                foreground_host_hidden: Some(false),
                foreground_hidden_workspace: Some(false),
                foreground_frame: Some(rect(0, 0, 40, 90)),
                chord_held: false,
                move_window: String::new(),
                pager_order: vec![WindowId("win-a".to_owned())],
                pager_frames: vec![PresentationPagerFrameV4 {
                    window: WindowId("win-a".to_owned()),
                    live: Some(rect(0, 0, 40, 90)),
                }],
                witness: None,
                foreground_out: None,
            }
        }
        let report = WorldReportV4 {
            contract_version: WORLD_CONTRACT_VERSION,
            adapter_incarnation: "adapter-1".to_owned(),
            core_generation: "gen-9".to_owned(),
            observation_seq: 1,
            request_seq: 1,
            request_id: "req-1".to_owned(),
            command_seq: None,
            command: None,
            screens: vec![ScreenReport {
                output: OutputId("out-a".to_owned()),
                full_rect: Some(rect(0, 0, 800, 600)),
                work_area: Some(rect(0, 0, 800, 560)),
                complete: true,
                scale: 1.0,
                identity: tiler_core::world_report::OutputIdentity::unknown(),
            }],
            held_screens: Vec::new(),
            windows: vec![v4_fact()],
            held_windows: Vec::new(),
            closed: vec![],
            native: vec![tiler_core::world_report::NativeObservation {
                output: OutputId("out-a".to_owned()),
                native_order: vec!["space-1".to_owned(), "space-2".to_owned()],
                current_native: Some("space-1".to_owned()),
                current_known: true,
                detached_current: None,
                occupancy: vec![
                    tiler_core::world_report::NativeOccupancy {
                        native: "space-1".to_owned(),
                        count: None,
                    },
                    tiler_core::world_report::NativeOccupancy {
                        native: "space-2".to_owned(),
                        count: None,
                    },
                ],
            }],
            held_native: Vec::new(),
            cursor: None,
            cursor_hit: None,
            focused_global: "win-a".to_owned(),
            foreground_known: true,
            focus_changes: None,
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
            visibility_attempts: Vec::new(),
            creation_attempts: Vec::new(),
            held_attempts: Vec::new(),
            state_attempts: Vec::new(),
            focus_feedback: Vec::new(),
            presentation: PresentationRowV4::Valid(v4_ingress()),
            intent_records: Vec::new(),
            renderer_input: None,
            pointer_activity: None,
            warp_spent: None,
        };
        let reply =
            match tiler_protocol::world_admission::handle_report_checked(&mut engine, &report, &[])
                .outcome
            {
                WorldOutcome::Accepted(reply) => reply,
                other => panic!("expected accepted, got {other:?}"),
            };
        assert!(
            !reply.presentation.pager.is_empty(),
            "engine publishes pager content"
        );
        // The reply's explicit trailing spare: exactly one pager row
        // carries the marker; the indicator binds that real id, never a
        // fabricated one.
        let trailing: Vec<String> = reply.presentation.pager[0]
            .workspaces
            .iter()
            .filter(|row| row.trailing)
            .map(|row| row.id.clone())
            .collect();
        assert_eq!(
            trailing.len(),
            1,
            "reply names exactly one trailing spare: {:?}",
            reply.presentation.pager[0]
                .workspaces
                .iter()
                .map(|row| (row.id.clone(), row.ordinal, row.trailing))
                .collect::<Vec<_>>()
        );
        let spare_id = trailing.into_iter().next().expect("trailing spare");
        assert!(
            !reply.presentation.pager[0].workspaces[0].trailing,
            "first pager row is the ordinary workspace"
        );
        let rows = vec![
            IndicatorRow {
                position: 1,
                ordinal: 1,
                sid: 1,
                current: true,
                detached_current: false,
                occupancy: SpaceOccupancy::Occupied,
                selectable: true,
                representative: None,
                core: Some(CoreRowTarget {
                    output: "out-a".to_owned(),
                    workspace: reply.presentation.pager[0].workspaces[0].id.clone(),
                    native_binding: Some("space-1".to_owned()),
                    spare: false,
                }),
                fullscreen: None,
            },
            IndicatorRow {
                position: 2,
                ordinal: 2,
                sid: 2,
                current: false,
                detached_current: false,
                occupancy: SpaceOccupancy::Unknown,
                selectable: true,
                representative: None,
                core: Some(CoreRowTarget {
                    output: "out-a".to_owned(),
                    workspace: spare_id.clone(),
                    native_binding: None,
                    spare: true,
                }),
                fullscreen: None,
            },
        ];
        let icons: Vec<Option<objc2::rc::Retained<objc2_app_kit::NSImage>>> = vec![None, None];
        let segments = super::native::assemble_segment_rows(&rows, None, &[], &icons, 5, 7);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[1].title, "2?");
        assert!(!segments[1].title.contains('+'));
        // Miniatures resolve by core id; the real spare id paints nothing
        // (no windows homed there) and unknown ids paint nothing.
        let minis = indicator_miniatures_for_id(
            &reply.presentation,
            &rows[0].core.as_ref().expect("core").workspace,
            (0xaa, 0xbb, 0xcc),
            26.0,
            crate::workspace_indicator::MINIATURE_BAND_H,
        );
        assert!(!minis.is_empty(), "bound core id paints");
        assert!(
            indicator_miniatures_for_id(
                &reply.presentation,
                &spare_id,
                (0xaa, 0xbb, 0xcc),
                26.0,
                crate::workspace_indicator::MINIATURE_BAND_H,
            )
            .is_empty(),
            "real spare id paints nothing without homed windows"
        );
        assert!(
            indicator_miniatures_for_id(
                &reply.presentation,
                "no-such-workspace",
                (0xaa, 0xbb, 0xcc),
                26.0,
                crate::workspace_indicator::MINIATURE_BAND_H,
            )
            .is_empty()
        );
        assert_eq!(
            rows[1].core.as_ref().expect("core").workspace,
            spare_id,
            "spare row binds the reply's real trailing id"
        );
    }
}
