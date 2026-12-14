#![forbid(unsafe_code)]

//! CLI contract. `help` and `check`/`preflight` (the default with no args)
//! never launch UI, event taps, AX control, or Space moves. Every other mode
//! is explicit and bounded.

use crate::config::{
    DEFAULT_AX_TIMEOUT_MS, DEFAULT_PROBE_SECONDS, DEFAULT_TAP_SECONDS, ProbeModifier,
};
use crate::tile::{DEFAULT_TILE_SECONDS, TileInput};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Preflight,
    AxEnumerate {
        max_windows: usize,
    },
    AxObserve {
        pid: u32,
        nonce: String,
        timeout_ms: u64,
    },
    AxSession {
        seconds: u64,
    },
    FocusSession {
        seconds: u64,
        appkit: bool,
    },
    FocusDiagnose {
        fallback: bool,
        appkit: bool,
    },
    AxSetFrame {
        pid: u32,
        nonce: String,
        wid: u32,
    },
    AxRaise {
        pid: u32,
        nonce: String,
        wid: u32,
    },
    InputTap {
        seconds: u64,
        suppress: bool,
    },
    InputSession {
        seconds: u64,
        route: crate::input_session::InputSessionRoute,
        post_route: crate::input_session::PostRoute,
        stall_once_ms: u64,
        physical_stall: bool,
        direct_disable_hold_ms: u64,
        direct_rearm: bool,
        disable_once: bool,
        watchdog_only: bool,
    },
    SecureInput,
    SpacesDiagnose {
        wid: Option<u32>,
        pid: Option<u32>,
        nonce: Option<String>,
    },
    CgOwnedWindows {
        pid: u32,
        nonce: String,
    },
    SpacesMove {
        pid: u32,
        nonce: String,
        wid: u32,
        space: u64,
        route: crate::spaces::SpaceMoveRoute,
        allow_untested: bool,
    },
    SpacesRestore {
        pid: u32,
        nonce: String,
        wid: u32,
        space: u64,
        allow_untested: bool,
    },
    SpacesSwitch {
        pid: u32,
        nonce: String,
        space: u64,
    },
    SpacesCreate {
        pid: u32,
        nonce: String,
        display: usize,
        route: crate::spaces::SpaceCreateRoute,
        allow_untested: bool,
    },
    SpacesDestroy {
        pid: u32,
        nonce: String,
        space: u64,
    },
    ProbeSpawn {
        hung_ms: u64,
        slow_ms: u64,
        seconds: u64,
        fixed_size: bool,
        regular_policy: bool,
        close_window_ms: u64,
        transient_panel_ms: u64,
        transient_sheet_ms: u64,
        space_join: bool,
    },
    /// LaunchServices fixture holder for the signed bundled helper: same
    /// owned-helper argv as [`Command::ProbeSpawn`] but launched as a fresh
    /// `Helper.app` instance through `open(1)`, so the helper carries the
    /// ordinary product identity (helper bundle plus executable plus
    /// `launchDate`) the scoped backend binds. Regular policy is inherent
    /// (Helper.app carries no `LSUIElement`); no `Child` is held — currency
    /// is the spawn record plus live-exe plus CURRENT window-nonce title.
    ProbeSpawnLs {
        hung_ms: u64,
        slow_ms: u64,
        seconds: u64,
        fixed_size: bool,
        close_window_ms: u64,
        transient_panel_ms: u64,
        transient_sheet_ms: u64,
        space_join: bool,
    },
    OwnedFrame {
        pid: u32,
        nonce: String,
        wid: u32,
    },
    OwnedMinimize {
        pid: u32,
        nonce: String,
        wid: u32,
        minimize: bool,
    },
    OwnedFullscreen {
        pid: u32,
        nonce: String,
        wid: u32,
        fullscreen: bool,
    },
    OwnedPost {
        pid: u32,
        nonce: String,
        chord: String,
    },
    OwnedDragPost {
        pid: u32,
        nonce: String,
        edge: String,
        x: String,
        y: String,
        control: bool,
    },
    OwnedCursor {
        x: Option<String>,
        y: Option<String>,
    },
    OwnedFocus {
        pid: u32,
        nonce: String,
        wid: u32,
    },
    TextEditPost {
        record: String,
        nonce: String,
        chord: String,
    },
    FixturePost {
        announcement: String,
        nonce: String,
        signer: String,
        caller: String,
        wid: u32,
        chord: String,
    },
    FixtureFocus {
        announcement: String,
        nonce: String,
        signer: String,
        caller: String,
        wid: u32,
    },
    FixtureZoomPress {
        announcement_file: String,
        caller: String,
        wid: u32,
        signer: String,
    },
    FixtureMenuPress {
        announcement_file: String,
        caller: String,
        wid: u32,
        item: String,
        signer: String,
    },
    FixtureFrameWrite {
        announcement_file: String,
        caller: String,
        wid: u32,
        x: String,
        y: String,
        w: String,
        h: String,
        signer: String,
    },
    FixtureFrameSample {
        announcement_file: String,
        caller: String,
        wid: u32,
        duration_ms: u64,
        interval_ms: u64,
        max_samples: u64,
        signer: String,
    },
    FixtureLeg {
        seconds: u64,
        chords: Vec<String>,
        preset: crate::input_policy::InputPreset,
        focus_follows_cursor: bool,
        hover_probe: bool,
        corrupt_intent_store: bool,
        signer: String,
    },
    FixtureRestart {
        mode: crate::fixture_restart::RestartMode,
        seconds: u64,
        windows: usize,
        floats: usize,
        preset: crate::input_policy::InputPreset,
        modifier: ProbeModifier,
        signer: String,
    },
    TextEditGrabInspect {
        record: String,
        nonce: String,
    },
    TextEditClose {
        record: String,
        nonce: String,
    },
    OwnedSpaceJoin {
        pid: u32,
        nonce: String,
    },
    SpacesOwnedRecovery {
        original: u64,
        temp: u64,
        seconds: u64,
        allow_untested: bool,
        probe_direct: bool,
        probe_bridged: bool,
    },
    SpacesBindings,
    SpacesDesktopApply {
        count: u32,
    },
    SpacesDesktopRevert,
    SpacesDesktopStatus,
    SpacesSwitchProbe {
        original: u64,
        temp: u64,
        seconds: u64,
        allow_untested: bool,
    },
    SpacesDragTransfer {
        original: u64,
        /// `Some` = two preexisting SIDs (creates/destroys no Space);
        /// `None` (`--temporary`) = create exactly one temp internally and
        /// remove only it afterwards.
        temp: Option<u64>,
        seconds: u64,
        allow_untested: bool,
        /// Explicit numbered-chord variant: post the configured Desktop-N
        /// chords for the original/temp SLS ordinals instead of the
        /// default relative arrows (refuses unusable holders before any
        /// input; never writes settings).
        numbered: bool,
    },
    DragDiagChord {
        countdown: u64,
        untagged: bool,
        allow_untested: bool,
    },
    DragDiagHold {
        countdown: u64,
        hold_secs: u64,
        allow_untested: bool,
    },
    DragDiagFull {
        countdown: u64,
        amethyst: bool,
        desktop: u32,
        untagged: bool,
        allow_untested: bool,
    },
    SpacesSession {
        seconds: u64,
        allow_untested: bool,
    },
    BorderSession {
        seconds: u64,
        regular_policy: bool,
    },
    GroupUnderlaySession {
        seconds: u64,
    },
    McInspect,
    McTree {
        labels: bool,
    },
    ProcIdentity {
        pid: u32,
    },
    CursorProbe,
    SpacesGrabDiagnose,
    CgInspect,
    CgDiff {
        before: String,
        after: String,
        benign_pids: Vec<u32>,
    },
    McRemoveEmpty {
        space: u64,
        allow_untested: bool,
    },
    /// Receipt-bound recovery of one proven owned Space whose only members
    /// are positively authenticated offscreen system surfaces. Never the
    /// default emptiness gate: explicit `--owned-receipt` opt-in only.
    McRemoveOwnedEmpty {
        space: u64,
        allow_untested: bool,
        verify_restored: bool,
    },
    SpacesSelect {
        display: usize,
        actions: Vec<crate::runtime_types::InputSemanticAction>,
    },
    McLifecycle {
        seconds: u64,
        display: usize,
        allow_untested: bool,
    },
    McRecover {
        temp: u64,
        original: u64,
        seconds: u64,
        display: usize,
        allow_untested: bool,
    },
    McRestoreFrontmost {
        pid: u32,
        wid: u32,
        space: u64,
        display: usize,
        allow_untested: bool,
    },
    McMembers {
        space: u64,
    },
    ProbeStop {
        pid: u32,
        nonce: String,
    },
    Tile {
        user_start: bool,
        scopes: Vec<String>,
        seconds: u64,
        input: TileInput,
        preset: crate::input_policy::InputPreset,
        /// True only when `--preset` was passed (settings file otherwise).
        preset_explicit: bool,
        /// Unscoped product mode (ordinary apps; `--scope` refused).
        unscoped: bool,
        /// Exact bundle-ID exclusions (unscoped only, repeatable).
        excluded: Vec<String>,
        /// Diagnostic-only stay injection (`--diag-stay-index 1|2`):
        /// exactly one numbered stay chord into the tap table (gated in
        /// tile validation: tap route, TextEdit-only scope, finite
        /// lifetime, duplicate-free chord). `None` by default.
        diag_stay: Option<u8>,
        /// Diagnostic-only trailing-slot click injection
        /// (`--diag-trailing-click` flag): once per run the actual
        /// rendered trailing binding loops back through the click channel
        /// (gated in tile validation: tap route, TextEdit-only scope,
        /// finite lifetime). `false` by default.
        diag_trailing_click: bool,
        /// Foreground log verbosity.
        log: crate::tile::TileLogLevel,
        /// Exact-run directory for graceful lifecycle (created by the
        /// foreground launcher): the owner polls `<dir>/stop-requested`
        /// and publishes its terminal outcome to `<dir>/outcome.json`.
        run_dir: Option<String>,
        /// Development-only fixture-owned Space SIDs (repeatable
        /// `--fixture-owned-space SID`) plus the recorded starting current
        /// (`--fixture-starting-space SID`): the exact native SIDs the leg
        /// controller created. Absent disables the gate (normal product
        /// unchanged); present arms the adapter actuator gates (exact
        /// fixture scope, never unscoped, explicit harness run directory).
        fixture_owned_spaces: Vec<u64>,
        fixture_starting_space: Option<u64>,
        /// Raw active-border selections (all unset = defaults; the settings
        /// file fills the gaps in `main`, then startup config).
        border: crate::dev_selection::BorderCli,
        /// Raw pager-highlight selections (all unset = defaults; the
        /// settings file fills the gaps in `main`, then startup config).
        /// Independent from the ring: an override here never touches the
        /// active border, and a border override never touches the focused
        /// miniature.
        pager_highlight: crate::dev_selection::PagerHighlightCli,
        /// Raw drag-preview selections (all unset = defaults; the settings
        /// file fills the gaps in `main`, then startup config).
        drag: crate::drag_drop::DragCli,
        /// Raw workspace-indicator selections (all unset = defaults; the
        /// settings file fills the gaps in `main`, then startup config).
        indicator: crate::workspace_indicator::IndicatorCli,
        /// Push output.focusFollowsCursor true through the core settings
        /// route (CLI only; never writes settings files).
        focus_follows_cursor: bool,
    },
    WorkspaceIndicatorStatus,
    WorkspaceIndicatorProof {
        seconds: u64,
        display: usize,
        allow_untested: bool,
    },
    ScopeInspect {
        scopes: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliRequest {
    pub modifier: ProbeModifier,
    /// True only when `--ctrl`/`--modifier`/`--meta` was passed explicitly
    /// (the settings file supplies the modifier otherwise).
    pub modifier_explicit: bool,
    pub command: Command,
    /// True only for modes that may touch UI/taps/AX/Space writes.
    pub may_mutate: bool,
}

pub fn help_text() -> String {
    format!(
        "tiler-macos (Phase 0 capability probe, {bundle})\n\
         \n\
         Default (no args) is `preflight`: nonmutating checks only, no UI/hooks.\n\
         `help` and `check|preflight` never launch UI, taps, AX control, or Space moves.\n\
         \n\
          usage: tiler-macos [--ctrl meta|ctrl|alt|shift] <command> [options]\n\
          \x20 (the Ctrl-role modifier defaults to ctrl; pass --ctrl meta for Cmd)\n\
         \n\
          nonmutating:\n\
           \x20 help                          this text\n\
           \x20 check|preflight               platform/arch/bundle/SLS-symbol preflight (no UI/hooks)\n\
           \x20 ax-enumerate [--max-windows N]  app/window counts only, no titles/content\n\
            \x20 focus-diagnose [--fallback] [--appkit]  read-only focus-oracle diagnosis (workspace+AX+CG legs, IDs/counts/statuses only; default raw systemwide+direct legs only, --fallback opts into experimental unproven evidence, --appkit opts into Accessory init)\n\
          \x20 secure-input                  observe Secure Input state only\n\
           \x20 spaces-diagnose [--wid WID [--pid PID --nonce HEX]]  read-only SLS display/Space/current/membership diagnostics\n\
           \x20 cg-owned-windows --pid PID --nonce HEX  read-only CGWindowList identity for the owned PID (no AX)\n\
           \x20 scope-inspect --scope BUNDLE [--scope BUNDLE ...]  read-only scoped metadata for named apps (AX role/frame/CG join/classify/Space, IDs only; no titles/content/paths; no writes)\n\
           \n\
            bounded owned-probe modes (require spawned probe target identity):\n\
            \x20 ax-observe --pid PID --nonce HEX --timeout-ms MS\n\
            \x20 \x20 (observes the owned session only; arbitrary/foreign PIDs refused)\n\
            \x20 ax-session [--seconds N]\n\
            \x20 \x20 (single bounded Child-holder AX session: focus-restoration proof\n\
            \x20 \x20 first, then pre-window + window-joined observers with driven\n\
            \x20 \x20 move/resize, owned self-activation, raise with readback,\n\
            \x20 \x20 frontmost restore, and a fixed-size partial-write leg;\n\
            \x20 \x20 no cross-command title auth inside)\n\
            \x20 focus-session [--seconds N] [--appkit]\n\
            \x20 \x20 (bounded Child-holder SLPS focus: original workspace+AX+CG\n\
            \x20 \x20 preimage, SAME-route unfocus-first when spawn already\n\
            \x20 \x20 focused (non-vacuous proof), SLPS focus to owned window\n\
            \x20 \x20 with agreement, SAME-route restore with agreement;\n\
            \x20 \x20 no activation API; default raw init, --appkit opts into\n\
            \x20 \x20 Accessory init for discrimination)\n\
            \x20 ax-set-frame --pid PID --nonce HEX --wid WID\n\
           \x20 ax-raise --pid PID --nonce HEX --wid WID\n\
           \x20 \x20 (refuses when focus preimage is foreign; never steals focus)\n\
            \x20 input-tap [--seconds N] [--suppress]  CGEventTap Ctrl-chord, finite RAII (max {max_tap}s)\n\
            \x20 \x20 (default observe-only, Keep always; --suppress arms exact-chord\n\
            \x20 \x20 KeyDown/KeyUp pair suppression only, unrelated keys always pass)\n\
             \x20 input-session --route tap [--seconds N] [--post-route session|hid] [--stall-once-ms MS] [--physical-stall] [--direct-disable-hold-ms MS] [--direct-rearm] [--disable-once] [--watchdog-only]\n\
             \x20 \x20 (bounded owned input fixture over the REAL native tile source:\n\
             \x20 \x20 dedicated owner thread, owned helper window, synthetic CG posts\n\
             \x20 \x20 with per-post oracle proof, helper delivery counters; --stall-once-ms\n\
             \x20 \x20 provokes a real OS timeout-disable; --physical-stall\n\
             \x20 \x20 needs --stall-once-ms and awaits ONE physical Ctrl+h press;\n\
             \x20 \x20 --direct-disable-hold-ms\n\
             \x20 \x20 parks the tap DIRECTLY OS-disabled for the exact-post\n\
             \x20 \x20 passthrough plus recovery proof (actual CGEventTapIsEnabled readbacks);\n\
             \x20 \x20 --direct-rearm re-arms EXPLICITLY after an intentional\n\
             \x20 \x20 own-fault DIRECT disable (old guard drops, FRESH source on the same owner);\n\
             \x20 \x20 --disable-once disables the tap directly once with\n\
             \x20 \x20 no fixture hold and no assumed notification kind, then reports the\n\
             \x20 \x20 ACTUAL recovery kind from the counters (user-input vs\n\
             \x20 \x20 unnotified-enabled-readback; never a timeout claim without the\n\
             \x20 \x20 actual timeout counter) and re-proves exact suppression;\n\
            \x20 \x20 --watchdog-only is 2..=5s with no helper/posts: arms the tap,\n\
            \x20 \x20 parks past the hard watchdog, dirty exit is the evidence; input LIVE only,\n\
            \x20 \x20 no tiling, no frame writes)\n\
           \x20 tile --user-start (--scope BUNDLE [--scope BUNDLE ...] | --unscoped [--exclude BUNDLE ...]) [--seconds N] [--input tap|off] [--preset authentic|compatible] [--log normal|verbose|trace] [--ctrl meta|ctrl|alt|shift] [--focus-follows-cursor]\n\
           \x20 \x20 (tile session: explicit --user-start plus a product selection are\n\
           \x20 \x20 mandatory — either a non-empty scoped allowlist (Ghostty/own/\n\
           \x20 \x20 unknown bundles never write) or --unscoped for ordinary apps on\n\
           \x20 \x20 each display's current Space (Ghostty an ordinary candidate;\n\
           \x20 \x20 own bundles plus --exclude stay out). Scoped lifetimes are\n\
           \x20 \x20 finite 1..={max_probe}s (default {default_tile}s); unscoped\n\
           \x20 \x20 --seconds 0 runs unbounded until owner exit or exact-PID stop.\n\
           \x20 \x20 event tap by default, off parks; authentic consumes\n\
            \x20 \x20 the exact supported chords while running, compatible leaves known\n\
            \x20 \x20 conflicting chords (unshifted Ctrl+arrows under the Ctrl meta) to macOS;\n\
            \x20 \x20 --diag-stay-index 1|2 is diagnostic-only (one numbered stay chord\n\
            \x20 \x20 Shift+Alt+digit into the tap table: needs --input tap plus exactly\n\
            \x20 \x20 --scope com.apple.TextEdit, never --unscoped; no product change);\n\
            \x20 \x20 --diag-trailing-click is diagnostic-only (one rendered trailing\n\
            \x20 \x20 slot binding loops back through the click channel: needs --input\n\
            \x20 \x20 tap plus exactly --scope com.apple.TextEdit, never --unscoped;\n\
            \x20 \x20 no product change);\n\
           \x20 \x20 modifier/preset/exclusions resolve CLI-over-settings-file;\n\
           \x20 \x20 active border on by default: [--no-active-border] [--active-border-width 0..=32]\n\
           \x20 \x20 [--active-border-gap 0..=64] [--active-border-radius 0..=64]\n\
           \x20 \x20 [--active-border-color #rrggbb] [--active-border-theme|--no-active-border-theme]\n\
           \x20 \x20 (width 3, gap 0, centerline radius 6, fallback #2a82da, theme on; border config\n\
           \x20 \x20 resolves CLI-over-settings-file like modifier/preset);\n\
           \x20 \x20 pager focused-miniature highlight defaults to the live system\n\
           \x20 \x20 accent: [--pager-highlight-color #rrggbb]\n\
           \x20 \x20 [--pager-highlight-theme|--no-pager-highlight-theme]\n\
           \x20 \x20 (fallback #2a82da, theme on; independent from the ring;\n\
           \x20 \x20 resolves CLI-over-settings-file like border);\n\
           \x20 \x20 drag preview on by default: [--no-drag-preview]\n\
           \x20 \x20 [--drag-preview-color #aarrggbb]\n\
           \x20 \x20 (fill #402a82da; drag config resolves CLI-over-settings-file);\n\
           \x20 \x20 workspace indicator on by default (all rows):\n\
           \x20 \x20 [--workspace-indicator all|current|off]\n\
           \x20 \x20 [--workspace-indicator-icons|--no-workspace-indicator-icons]\n\
           \x20 \x20 (indicator config resolves CLI-over-settings-file);\n\
           \x20 \x20 --run-dir DIR opts into exact-run lifecycle (stop file\n\
           \x20 \x20 polled every cadence, terminal outcome published to\n\
           \x20 \x20 DIR/outcome.json);\n\
           \x20 \x20 --fixture-owned-space SID (repeatable) plus\n\
           \x20 \x20 --fixture-starting-space SID arm the development-only\n\
           \x20 \x20 fixture-owned Space gate (exact fixture scope, never\n\
           \x20 \x20 unscoped, explicit harness run directory; absent leaves\n\
           \x20 \x20 the normal product unchanged);\n\
           \x20 \x20 --focus-follows-cursor pushes output.focus-follows-cursor true to the core settings route (CLI only; never writes settings files);\n\
           \x20 \x20 At startup, the preset only selects which chords tile intercepts;\n\
           \x20 \x20 startup does not change Desktop-N shortcuts. Run `spaces-desktop-apply`\n\
           \x20 \x20 to enable them explicitly and `spaces-desktop-revert` to revert;\n\
           \x20 \x20 stop leaves windows in place, never restores)\n\
            \x20 spaces-move --pid PID --nonce HEX --wid WID --space ID [--route direct|bridged] --allow-untested\n\
            \x20 \x20 (owned SLS move with preimage + effect readback; experimental:\n\
            \x20 \x20 one gated dispatch observed no-effect on an owned fixture (direct);\n\
            \x20 \x20 explicit route (default direct, no fallback) plus opt-in per invocation; never auto-restores - run spaces-restore\n\
            \x20 \x20 separately; the single-shot inverse is unverified, the separate\n\
            \x20 \x20 public held-Child recovery is proven per run)\n\
           \x20 spaces-restore --pid PID --nonce HEX --wid WID --space ID --allow-untested\n\
           \x20 \x20 (independent restore with the same identity validation; usable after mover exit)\n\
            \x20 spaces-switch --pid PID --nonce HEX --space ID\n\
            \x20 spaces-destroy --pid PID --nonce HEX --space ID\n\
            \x20 \x20 (single-shot, explicitly unsupported: no implemented single-shot\n\
            \x20 \x20 route here; report the route, never execute — surveyed non-SA\n\
            \x20 \x20 single-shot alternatives are visible AX Mission Control\n\
            \x20 \x20 automation (create/remove/goto) and global synthetic gestures /\n\
            \x20 \x20 drag+system-chord (switch/move), unimplemented single-shot here,\n\
            \x20 \x20 never a SIP rejection; use the bounded gated probes instead:\n\
            \x20 \x20 spaces-switch-probe, spaces-owned-recovery,\n\
            \x20 \x20 mc-lifecycle/mc-recover/mc-members/mc-restore-frontmost,\n\
            \x20 \x20 spaces-bindings)\n\
            \x20 spaces-create --pid PID --nonce HEX [--display INDEX] [--route mission-control-ax] [--allow-untested]\n\
            \x20 \x20 (off by default: no --route reports the explicitly unsupported\n\
            \x20 \x20 surveyed route; --route mission-control-ax requires\n\
            \x20 \x20 --allow-untested (exit 2 otherwise): opt-in AX Mission Control\n\
            \x20 \x20 create leg, untested live, one press with no retry, unproven\n\
            \x20 \x20 creator identity, never removes a Space)\n\
               \x20 probe-spawn [--hung-ms MS] [--slow-ms MS] [--seconds N] [--fixed-size] [--regular-policy] [--close-window-ms MS] [--transient-panel-ms MS] [--transient-sheet-ms MS] [--space-join]\n\
              \x20 \x20 (bounded owned holder: spawns one helper and holds its exact\n\
              \x20 \x20 Child to the deadline; --regular-policy prefers the dedicated\n\
              \x20 \x20 signed helper .app executable (tile-admittable helper bundle);\n\
              \x20 \x20 --close-window-ms self-closes the owned window at that deadline\n\
              \x20 \x20 while the app stays alive to its seconds deadline;\n\
              \x20 \x20 --transient-panel-ms opens a native utility panel that\n\
              \x20 \x20 self-closes at that deadline while the main window stays\n\
              \x20 \x20 alive; --transient-sheet-ms presents a true attached\n\
              \x20 \x20 sheet that dismisses at that deadline, parent stays alive)\n\
              \x20 probe-spawn-ls [--hung-ms MS] [--slow-ms MS] [--seconds N] [--fixed-size] [--close-window-ms MS] [--transient-panel-ms MS] [--transient-sheet-ms MS] [--space-join]\n\
              \x20 \x20 (bounded owned LS holder: launches one signed Helper.app\n\
              \x20 \x20 instance through LaunchServices so it carries the ordinary\n\
              \x20 \x20 product identity (helper bundle plus launch date) the scoped\n\
              \x20 \x20 backend binds; regular policy inherent, no Child held —\n\
              \x20 \x20 record plus live-exe plus window-nonce title prove currency)\n\
             \x20 owned-frame --pid PID --nonce HEX --wid WID\n\
             \x20 \x20 (read-only owned window state: AX + CG frames, minimized,\n\
             \x20 \x20 fullscreen, role; IDs/geometry only, never titles/content)\n\
              \x20 owned-minimize --pid PID --nonce HEX --wid WID (--minimize | --restore)\n\
              \x20 \x20 (explicit owned minimize/restore with preimage + readback proof)\n\
              \x20 owned-fullscreen --pid PID --nonce HEX --wid WID (--enter | --exit)\n\
              \x20 \x20 (fixture-only owned native-fullscreen enter/exit with\n\
              \x20 \x20 preimage + readback proof; helper preflight only, never\n\
              \x20 \x20 a shipped feature)\n\
             \x20 owned-post --pid PID --nonce HEX --chord NAME\n\
             \x20 \x20 (ONE semantic tile chord through the native session stream:\n\
             \x20 \x20 focus-h/j/k/l, focus-left/right, move-h/j/k/l, move-left/right,\n\
             \x20 \x20 float-g, grow-h/j/k/l, grow-left/right, shrink-h/j/k/l,\n\
             \x20 \x20 shrink-left/right, orientation-o, select-1..9 (armed\n\
             \x20 \x20 existing-Space selects; select-0 stays unarmed), send-1..9\n\
             \x20 \x20 (armed Ctrl+Shift+digit send-follow test transport;\n\
             \x20 \x20 send-0 stays unarmed);\n\
             \x20 \x20 truthfully synthetic, untagged session post (tap consumes\n\
             \x20 \x20 like the user's chord and forwards to the engine; the\n\
             \x20 \x20 own-switch tag would bypass the engine and proves\n\
             \x20 \x20 nothing about runtime selection), oracle-gated per edge,\n\
             \x20 \x20 helper targets only, never Ghostty)\n\
             \x20 owned-drag-post --pid PID --nonce HEX --edge down|drag|up|escape --x X --y Y [--plain]\n\
             \x20 \x20 (PARKED: always refuses before any live touch until a balanced\n\
             \x20 \x20 per-PID release contract is proven; a lone down or paired Escape\n\
             \x20 \x20 could otherwise leave unmatched input)\n\
             \x20 owned-cursor [--x X --y Y]\n\
             \x20 \x20 (read-only cursor readback, or a bounded warp to the explicit\n\
             \x20 \x20 point with before/after readback; moves the pointer only,\n\
             \x20 \x20 never clicks or targets a window; the leg driver owns the\n\
             \x20 \x20 preimage and verifies the restore with a second read)\n\
              \x20 owned-focus --pid PID --nonce HEX --wid WID\n\
              \x20 \x20 (SLPS focus dispatch to one exact owned window with agreement)\n\
              \x20 textedit-post --record PATH --nonce HEX --chord NAME\n\
              \x20 \x20 (diagnostic-only disposable TextEdit tap: one tile-catalogue\n\
              \x20 \x20 chord down/up (the exact owned-post vocabulary plus one\n\
              \x20 \x20 diagnostic-only `escape` - fixed keycode 53 flags 0 for a\n\
              \x20 \x20 same-record document-title popover dismiss - plus stay-1/2\n\
              \x20 \x20 plus select-0/send-0 plus rel-prev/rel-next/prev-toggle\n\
              \x20 \x20 (bound catalogue bindings with product flags) - so the\n\
              \x20 \x20 product tap test transport\n\
              \x20 \x20 - send-2 then send-1 and the selects - can run with TextEdit\n\
              \x20 \x20 foreground) to the run-owned disposable\n\
              \x20 \x20 document bound by the record file; frontmost-TextEdit plus\n\
              \x20 \x20 disposable-identity proof before EACH edge with unconditional\n\
              \x20 \x20 cleared-modifier release; never helper input)\n\
              \x20 textedit-grab-inspect --record PATH --nonce HEX\n\
              \x20 \x20 (read-only grab-point inspection for the same run-owned\n\
              \x20 \x20 disposable TextEdit document: same record/nonce gates plus\n\
              \x20 \x20 fresh frame proof, then AX role/subrole + AX/WS hit owners\n\
              \x20 \x20 at the five standard titlebar candidates; IDs only, no\n\
              \x20 \x20 posts/writes/moves on any path)\n\
              \x20 textedit-close --record PATH --nonce HEX\n\
              \x20 \x20 (diagnostic-only close of the same run-owned disposable\n\
              \x20 \x20 TextEdit document: same record/nonce gates plus the\n\
              \x20 \x20 per-edge proof, then one exact AX close-button press\n\
              \x20 \x20 (no synthetic input, no key API, no chord vocabulary)\n\
              \x20 \x20 with AX-absence verification; a save sheet stops with\n\
              \x20 \x20 no dismiss; diagnostic-only)\n\
              \x20 fixture-post --announcement JSON --nonce HEX --signer REQUIREMENT --caller ID --wid WID --chord NAME\n\
              \x20 \x20 (REFUSED outside the leg controller: a single-shot\n\
              \x20 \x20 external lifecycle cannot certify the mandatory\n\
              \x20 \x20 baselines; use fixture-leg below)\n\
              \x20 fixture-focus --announcement JSON --nonce HEX --signer REQUIREMENT --caller ID --wid WID\n\
              \x20 \x20 (REFUSED outside the leg controller like fixture-post;\n\
              \x20 \x20 use fixture-leg below)\n\
              \x20 fixture-zoom-press --announcement-file PATH --caller ID --wid WID --signer REQUIREMENT\n\
              \x20 \x20 (development-only standalone button diagnostic: fresh\n\
              \x20 \x20 signed-fixture proof plus exactly one native AXZoomButton\n\
              \x20 \x20 AXPress with before/after facts; no input synthesis, no\n\
              \x20 \x20 menu traversal; MAY ENTER FULLSCREEN; one press per invocation)\n\
              \x20 fixture-menu-press --announcement-file PATH --caller ID --wid WID --item zoom|fill|tile-left|tile-right|return --signer REQUIREMENT\n\
              \x20 \x20 (development-only standalone menu diagnostic: fresh\n\
              \x20 \x20 signed-fixture proof plus selected-focus agreement plus\n\
              \x20 \x20 exactly one Window-menu AXPress with before/after\n\
              \x20 \x20 inventory; fixed five-item vocabulary, no input\n\
              \x20 \x20 synthesis; one press per invocation)\n\
              \x20 fixture-frame-write --announcement-file PATH --caller ID --wid WID --x X --y Y --width W --height H --signer REQUIREMENT\n\
              \x20 \x20 (development-only standalone frame diagnostic: fresh\n\
              \x20 \x20 signed-fixture proof plus exactly one cross-process\n\
              \x20 \x20 AXPosition/AXSize write with before/after frame facts;\n\
              \x20 \x20 ordinary bounded frame only, no button press, no menu\n\
              \x20 \x20 traversal, no input synthesis; per-leg statuses, no\n\
              \x20 \x20 replay, no automatic restore; one write per invocation)\n\
              \x20 fixture-frame-sample --announcement-file PATH --caller ID --wid WID --signer REQUIREMENT [--duration-ms N] [--interval-ms N] [--max-samples N]\n\
              \x20 \x20 (development-only read-only frame sampler: fresh\n\
              \x20 \x20 signed-fixture proof plus bounded timestamped AX-frame\n\
              \x20 \x20 samples off the retained joined window on the shared\n\
              \x20 \x20 host monotonic clock; defaults 5000ms/20ms/256, caps\n\
              \x20 \x20 5000/1000/256; run concurrently with exactly one\n\
              \x20 \x20 action invocation and join stamps offline; no writes,\n\
              \x20 \x20 no press, no focus changes, no input synthesis)\n\
              \x20 fixture-leg --chord NAME [--chord NAME ...] --signer REQUIREMENT [--seconds N] [--preset compatible|authentic] [--focus-follows-cursor] [--hover-probe] [--corrupt-intent-store]\n\
              \x20 \x20 (development-only fixture leg: the complete controller\n\
              \x20 \x20 entry from baseline through owned shutdown. Captures\n\
              \x20 \x20 the full baseline before ANY setup effect, launches\n\
              \x20 \x20 the signed fixture bundle into a private run dir,\n\
              \x20 \x20 spawns the fixture-scoped product (--scope exactly\n\
              \x20 \x20 io.github.omnitiler.live-fixture, default Compatible\n\
              \x20 \x20 preset), proves the return on a new owned Space before\n\
              \x20 \x20 space-mutating chords, drives each chord to its owned\n\
              \x20 \x20 window, then restores the starting Space and compares\n\
              \x20 \x20 the teardown; default 90s, one --chord per owned\n\
              \x20 \x20 window in order; --focus-follows-cursor forwards the\n\
              \x20 \x20 tile override; --hover-probe adds the opt-in bounded\n\
              \x20 \x20 native hover/focus-follows-cursor/recency proof after\n\
              \x20 \x20 the chords, needs >=3 chords plus the flag, and\n\
              \x20 \x20 launches the product with stage-timing diagnostics;\n\
              \x20 \x20 --corrupt-intent-store pre-seeds the isolated product\n\
              \x20 \x20 store with malformed JSON and requires one bounded\n\
              \x20 \x20 startup diagnostic while the product still tiles and\n\
              \x20 \x20 shuts down cleanly; the leg-only --chord maximize-toggle\n\
              \x20 \x20 sends two real maximize-m presses through the product\n\
              \x20 \x20 tap and requires native apply plus exact base restore\n\
              \x20 \x20 evidence, not slice-5 acceptance; --chord float-placement\n\
              \x20 \x20 samples first float and re-float with a second owned\n\
              \x20 \x20 window; use --chord pager-switch alone to observe the\n\
              \x20 \x20 pager across a switch between two owned Spaces; use\n\
              \x20 \x20 --chord apply-send alone under Compatible for the\n\
              \x20 \x20 explicit-Apply verification arm: one controller-derived\n\
              \x20 \x20 send-follow to a pinned distinct owned target that must\n\
              \x20 \x20 refuse at native Desktop-N holder resolution with zero\n\
              \x20 \x20 workspace-effect posts and no settings writes; use\n\
              \x20 \x20 --chord detached-fullscreen alone under Authentic\n\
              \x20 \x20 for two separately restored main/non-main fullscreen\n\
              \x20 \x20 cases and trailing Desktop reuse on both displays;\n\
              \x20 \x20 use --chord detached-focus-stay alone under Authentic\n\
              \x20 \x20 for main-display Up/Down retention without a vertical neighbor;\n\
              \x20 \x20 use --chord detached-born-fullscreen alone under Authentic\n\
              \x20 \x20 on one display for a member that is native fullscreen\n\
              \x20 \x20 before the product starts, selected by your own prompted\n\
              \x20 \x20 left-clicks on its indicator segments (no pointer input\n\
              \x20 \x20 is synthesized; needs --seconds 120);\n\
              \x20 \x20 use --chord composite-readback alone under Compatible\n\
              \x20 \x20 for one signed D2 append sample (main display default,\n\
              \x20 \x20 Desktop 1 current on every display, macOS 27+; one or\n\
              \x20 \x20 more extended displays). The -reopen, -unrelated-close and\n\
              \x20 \x20 -unexpected-row suffixes select the negative legs; the\n\
              \x20 \x20 -secondary and -reopen-secondary chords (main only\n\
              \x20 \x20 otherwise) pin the unique non-main display.\n\
              \x20 \x20 No product launch or Dock swipe; verdicts are logged only;\n\
              \x20 \x20 use socket-burst alone for two-display fixture churn with no tap,\n\
              \x20 \x20 frame-burst alone for guarded directional move chords, or\n\
              \x20 \x20 focus-burst alone for guarded directional focus with one\n\
              \x20 \x20 typed pre-edge reselection on a same-lifetime focus handoff;\n\
              \x20 \x20 both chord bursts use 0ms and 25ms dispatch gaps, independent\n\
              \x20 \x20 native frame sampling and retained product trace. The -wide\n\
              \x20 \x20 variants increase the window count. Burst arms refuse --hover-probe,\n\
              \x20 \x20 --corrupt-intent-store and --focus-follows-cursor; use\n\
              \x20 \x20 rapid-numbered, rapid-right-x3, rapid-right-once,\n\
              \x20 \x20 rapid-previous,\n\
              \x20 \x20 rapid-burst13-first5 or rapid-burst13-first4 alone under\n\
              \x20 \x20 Compatible for guarded rapid workspace-selection sequences\n\
              \x20 \x20 on five controller-owned Desktops (fixture launched\n\
              \x20 \x20 --all-desktops for rapid arms only, fresh pin before\n\
              \x20 \x20 each down with other display rows pinned, one focus,\n\
              \x20 \x20 observed first issue before back-to-back follow-ups,\n\
              \x20 \x20 trace-classified with independent final readback))\n\
              \x20 fixture-restart --mode m3|m4 --signer REQUIREMENT [--windows N] [--floats N] [--seconds N] [--preset compatible|authentic]\n\
              \x20 \x20 (development-only guarded two-launch controller: one\n\
              \x20 \x20 authenticated fixture instance, its owned windows and one\n\
              \x20 \x20 isolated intent store survive two separately identified\n\
              \x20 \x20 signed product launches sharing that store. The first\n\
              \x20 \x20 launch must publish clean terminal evidence and its exact\n\
              \x20 \x20 PID/lifetime must be independently gone before launch two;\n\
              \x20 \x20 immediately before launch two the fixture join, owned\n\
              \x20 \x20 current Space/topology and exact store bytes plus metadata\n\
              \x20 \x20 are rechecked. No input is posted to launch two. m3 floats\n\
              \x20 \x20 the first --floats windows (default 4 windows, 2 floats)\n\
              \x20 \x20 and requires exact per-window float frames plus the same\n\
              \x20 \x20 unordered tile-rectangle multiset after restart; m4 uses\n\
              \x20 \x20 two windows, proves a distinct composed maximize overlay\n\
              \x20 \x20 before the first stop, then requires the exact settled base\n\
              \x20 \x20 after restart; the store must be unchanged in both modes;\n\
              \x20 \x20 owned teardown runs on every path and removes only the\n\
              \x20 \x20 private store)\n\
              \x20 owned-space-join --pid PID --nonce HEX\n\
              \x20 \x20 (public AppKit self-action: helper joins its OWN window\n\
              \x20 \x20 to the current Space via MoveToActiveSpace + self-activate\n\
              \x20 \x20 with exact collectionBehavior restore; no WID, no SLS,\n\
              \x20 \x20 no synthetic events; needs --space-join helper)\n\
            \x20 spaces-owned-recovery --original SID --temp SID [--seconds N] --allow-untested [--probe-direct|--probe-bridged]\n\
            \x20 \x20 (bounded owned public recovery battery, default 120s, minimum 60s:\n\
            \x20 \x20 spawn one regular-policy helper, prove O->T->O with exact\n\
            \x20 \x20 membership plus exact frame restoration, stop exactly that\n\
            \x20 \x20 helper; creates/destroys no Space, attempts no SLS move,\n\
            \x20 \x20 posts no synthetic events; explicit opt-in per invocation;\n\
            \x20 \x20 --probe-direct additionally runs ONE gated direct-SLS move (or --probe-bridged ONE gated bridged move; never both)\n\
            \x20 \x20 after O->T->O in a separate short-lived mover child with\n\
            \x20 \x20 delayed readbacks plus independent public restore)\n\
            \x20 spaces-bindings\n\
            \x20 \x20 (read-only effective symbolic-hotkey table via public\n\
            \x20 \x20 CopySymbolicHotKeys: chord + enabled entries with NO symbolic\n\
            \x20 \x20 IDs (index is never an ID), plus Ctrl+Left/Right\n\
            \x20 \x20 corroboration; no settings reads or writes)\n\
            \x20 spaces-desktop-apply [--count N]\n\
            \x20 \x20 (explicit Authentic Desktop-N enable: enables Switch to\n\
            \x20 \x20 Desktop 1..=N (default 9, max 10) session-effectively\n\
            \x20 \x20 via SkyLight SPI with owned exact preimages; the durable\n\
            \x20 \x20 preimage publishes before the first write and is never\n\
            \x20 \x20 overwritten (a second Apply resumes); every write reads\n\
            \x20 \x20 back; per-ID failures never block siblings; no plist is\n\
            \x20 \x20 written and reboot persistence is unverified)\n\
            \x20 spaces-desktop-revert\n\
            \x20 \x20 (explicit conditional restore of the owned preimages:\n\
            \x20 \x20 entries changed after Apply are preserved and reported,\n\
            \x20 \x20 never overwritten; the preimage file is removed only on\n\
            \x20 \x20 a clean full restore)\n\
            \x20 spaces-desktop-status\n\
            \x20 \x20 (read-only Desktop-N status: preimage presence plus\n\
            \x20 \x20 effective Ctrl+digit corroboration; no settings reads\n\
            \x20 \x20 or writes)\n\
            \x20 spaces-switch-probe --original SID --temp SID [--seconds N] --allow-untested\n\
            \x20 \x20 (bounded same-display switch comparison, default 120s, minimum\n\
            \x20 \x20 60s: two owned regular-policy helpers bracket arrow legs\n\
            \x20 \x20 (enabled Ctrl+Right/Left down/up, exact-helper oracle per\n\
            \x20 \x20 edge) and the yabai began/ended gesture pair (same display,\n\
            \x20 \x20 no warp/click); creates/destroys no Space, performs no SLS\n\
            \x20 \x20 move, posts no tap input; explicit opt-in per invocation)\n\
             \x20 cg-inspect (read-only unfiltered title-free window snapshot)\n\
             \x20 cg-diff --before PATH --after PATH [--benign-pid PID ...] (read-only title-free compare over two cg-inspect dumps: missing/added/drifted windows; exit 1 on drift, never clean over roster changes; a listed pid's offscreen identical-geometry replacement classifies as benign host churn with the raw roster retained)\n\
             \x20 mc-remove-empty --space SID --allow-untested (one exact noncurrent empty user SID, no broad cleanup)\n\
             \x20 mc-remove-empty --space SID --allow-untested --owned-receipt (receipt-bound recovery of one\n\
             \x20 \x20 leg-created noncurrent User SID recorded by the retained receipt set: exact preimage\n\
             \x20 \x20 plus one append, re-read live; every member offscreen WindowManager/Dock/WindowServer/\n\
             \x20 \x20 Finder/ControlCenter chrome, unknown membership refuses; default emptiness unchanged)\n\
             \x20 \x20 Add --verify-restored to compare the retained preimage without any live action.\n\
             \x20 spaces-select [--display N] --action ID [--action ID ...]\n\
             \x20 \x20 (select-only batch, e.g. workspace-select-0, workspace-select-1, workspace-previous; changes persist, history lasts this invocation; the product tile arms the 18 existing-Space selects as hotkeys, trailing select-0 stays explicit-only)\n\
             \x20 spaces-grab-diagnose (bounded owned helper, unfiltered CG/AX/input hit snapshots before/after MC; zero synthetic posts)\n\
             \x20 cursor-probe (read-only one-shot pointer/AX hit/role diagnostic; no posts, no settings writes)\n\
             \x20 spaces-drag-transfer --original SID (--temp SID | --temporary) [--seconds N] --allow-untested [--numbered]\n\
            \x20 \x20 (bounded owned titlebar-drag transfer, default 120s,\n\
            \x20 \x20 minimum 60s: one owned helper, independent public\n\
            \x20 \x20 self-join recovery proven first, then a synthetic\n\
            \x20 \x20 titlebar-drag plus tagged Ctrl+arrow chord outward with\n\
            \x20 \x20 an exact drag-back inverse; --temp runs over two\n\
            \x20 \x20 preexisting SIDs (creates/destroys no Space),\n\
            \x20 \x20 --temporary creates exactly one temp on the original's\n\
            \x20 \x20 display (baseline must read exactly [original]) and\n\
            \x20 \x20 removes only it afterwards; --numbered posts the configured Desktop-N chords for the SLS ordinals (refuses unusable holders before any input, never writes settings); performs no SLS move,\n\
            \x20 \x20 writes no preferences; explicit\n\
            \x20 \x20 opt-in per invocation)\n\
           \x20 drag-diag-chord [--countdown N] [--untagged] --allow-untested\n\
           \x20 \x20 (user-run chord-only: countdown default 5, then exactly one\n\
           \x20 \x20 synthetic Ctrl+Right down/up through the transfer-identical\n\
           \x20 \x20 HID path; no helper/ownership -- you physically hold the\n\
           \x20 \x20 TextEdit titlebar; --untagged drops the own-switch tag)\n\
           \x20 drag-diag-hold [--countdown N] [--hold-secs N] --allow-untested\n\
           \x20 \x20 (user-run hold-only: countdown default 5 while you position\n\
           \x20 \x20 the real cursor, capture once with AX+WindowServer guards,\n\
           \x20 \x20 mouse down plus the small executor drag, bounded hold\n\
           \x20 \x20 (default 6, max 15) for YOUR physical Ctrl+Right, then a\n\
           \x20 \x20 guaranteed same-point mouse-up)\n\
           \x20 drag-diag-full [--countdown N] [--amethyst [--desktop N]] [--untagged] --allow-untested\n\
           \x20 \x20 (user-run full synthetic drag/chord/release at the captured\n\
           \x20 \x20 cursor point: tagged Ctrl+Right, or the Amethyst Desktop-N\n\
           \x20 \x20 sequence (default Desktop 2; configured chord read live,\n\
           \x20 \x20 refused when disabled -- never a settings write); one shot,\n\
           \x20 \x20 no inverse, no focus/restore writes)\n\
           \x20 \x20 (interrupts release first: Ctrl+C during countdown cancels\n\
           \x20 \x20 with nothing posted; countdown/capture prompts always print\n\
           \x20 \x20 to stderr (live under the launch wrapper's --stream) while\n\
           \x20 \x20 stdout stays JSON-only; Ctrl+C stops the launch wrapper, not\n\
           \x20 \x20 the signed child, which always self-releases on its bounded deadline)\n\
           \x20 spaces-session [--seconds N] [--allow-untested]\n\
           \x20 \x20 (single bounded Child-holder session: lifecycle proofs, CG identity,\n\
           \x20 \x20 membership/topology/permission readbacks; dispatches no Space writes;\n\
           \x20 \x20 never cross-command title auth)\n\
           \x20 border-session [--seconds N] [--regular-policy]\n\
           \x20 \x20 (bounded cross-process carrier fixture, default 60s, 30..=120s\n\
           \x20 \x20 real deadline: owned carrier panel here plus a SEPARATE owned\n\
           \x20 \x20 helper target; proves global CG ordering, frame tracking,\n\
           \x20 \x20 focus isolation (helper-only activation), fence hide/restore,\n\
           \x20 \x20 foreign-fullscreen hide and verified teardown; --regular-policy\n\
           \x20 \x20 opts the HELPER into regular activation; no taps, no Space\n\
           \x20 \x20 writes, no synthetic keys, click-through parked)\n\
           \x20 group-underlay-session [--seconds N]\n\
           \x20 \x20 (bounded cross-process underlay fixture, default 75s, 45..=90s\n\
           \x20 \x20 real deadline: owned fill panel here plus TWO owned member\n\
           \x20 \x20 helpers and one nonmember receipt helper; proves global CG\n\
           \x20 \x20 below-member ordering, reflow tracking, focus isolation,\n\
           \x20 \x20 fill click-through, fence hide/restore, member-fullscreen\n\
           \x20 \x20 hide and verified teardown; no taps, no Space writes)\n\
            \x20 mc-inspect\n\
            \x20 \x20 (read-only Mission Control probe: session lock, AX trust, Dock\n\
            \x20 \x20 identity, MC-group presence, sanitized topology; no launch, no\n\
            \x20 \x20 traversal past presence, no writes, no synthetic events)\n\
            \x20 mc-tree [--labels]\n\
            \x20 \x20 (read-only bounded AX child-tree dump of the Dock, Mission\n\
            \x20 \x20 Control and WindowManager shell processes: path, role, subrole,\n\
            \x20 \x20 identifier, AXDisplayID, action names and children; --labels also\n\
            \x20 \x20 reads AXTitle/AXDescription; no launch, no presses, no writes)\n\
            \x20 proc-identity --pid PID\n\
            \x20 \x20 (read-only process/login-namespace identity: target bundle plus\n\
            \x20 \x20 LaunchServices launch date (null when never launched through\n\
            \x20 \x20 LaunchServices) beside this observer's own audit user/session\n\
            \x20 \x20 ids from getaudit_addr(2); no titles/content/paths, no writes)\n\
            \x20 workspace-indicator-status\n\
            \x20 \x20 (read-only indicator dump: fresh single-display user row plus\n\
            \x20 \x20 per-row occupancy/current/selectable (ordinals and counts only,\n\
            \x20 \x20 no titles/bundles/paths); no status item is created, no writes,\n\
            \x20 \x20 no synthetic events)\n\
              \x20 workspace-indicator-proof [--seconds N] [--display INDEX] --allow-untested\n\
              \x20 \x20 (bounded live proof over the PRODUCTION indicator guard\n\
              \x20 \x20 (same status item, segments, bindings, and guarded drain):\n\
              \x20 \x20 one-Space baseline only, one LS-launched owned helper\n\
              \x20 \x20 (signed bundle layout required — never a cargo exe),\n\
              \x20 \x20 one temp Space, appear/current readbacks over retained\n\
              \x20 \x20 occupancy, native switch update, off-current Occupied,\n\
              \x20 \x20 ONE fresh synthetic segment click pair with dual hit\n\
              \x20 \x20 identity plus release, engine-lane verified arrival,\n\
              \x20 \x20 observed teardown, exact one-Space/current restoration;\n\
              \x20 \x20 default 120s, minimum 60s; explicit opt-in per invocation,\n\
              \x20 \x20 no default mutation; never executed without\n\
              \x20 \x20 --allow-untested)\n\
              \x20 mc-lifecycle [--seconds N] [--display INDEX] --allow-untested\n\
              \x20 \x20 (bounded temp-Space lifecycle, default 60s, minimum 45s:\n\
              \x20 \x20 create exactly one Space on the display, go to it and back,\n\
              \x20 \x20 remove ONLY the created Space; public NSWorkspace toggle +\n\
              \x20 \x20 public Dock AX, zero window writes, zero synthetic posts;\n\
              \x20 \x20 explicit opt-in per invocation, no default mutation; experimental:\n\
              \x20 \x20 the integrated run is NOT passed (first run failed on the\n\
              \x20 \x20 immediate goto) — only the separate corrected recovery+remove\n\
              \x20 \x20 passed)\n\
             \x20 mc-recover --temp SID --original SID [--seconds N] [--display INDEX] --allow-untested\n\
             \x20 \x20 (bounded recovery for one previously adopted temp: adopt ONLY\n\
             \x20 \x20 the exact ordered [original, temp] topology on the display,\n\
             \x20 \x20 go back to the original (settled readback, never a replay),\n\
             \x20 \x20 verify the natural Ghostty return, enumerate temp residuals\n\
             \x20 \x20 read-only, and remove ONLY that temp when the strict\n\
             \x20 \x20 emptiness gate already proves clear (else parked, never\n\
             \x20 \x20 clean); creates no Space; explicit opt-in per invocation)\n\
             \x20 mc-members --space SID\n\
             \x20 \x20 (read-only Space-members inspection: every live member of\n\
             \x20 \x20 the Space, shell chrome included, with PID/WID/bundle/\n\
             \x20 \x20 layer/onscreen/bounds/membership, plus the read-only\n\
             \x20 \x20 focus-oracle legs and protected Ghostty snapshot; IDs and\n\
             \x20 \x20 geometry only, never titles/content; no launch, no writes)\n\
             \x20 mc-restore-frontmost --pid PID --wid WID --space SID [--display INDEX] --allow-untested\n\
             \x20 \x20 (guarded Ghostty-only frontmost restoration: ONE public\n\
             \x20 \x20 app activation of exactly the captured original PID/WID\n\
             \x20 \x20 (live bundle must read com.mitchellh.ghostty), with a\n\
             \x20 \x20 current-Space guard plus full selected-oracle agreement\n\
             \x20 \x20 and geometry/membership/exe stability readback; no\n\
             \x20 \x20 keystrokes, no window writes, no synthetic events;\n\
             \x20 \x20 explicit opt-in per invocation)\n\
             \x20 probe-stop --pid PID --nonce HEX (exact-identity stop only)\n",
        bundle = crate::BUNDLE_ID,
        max_tap = crate::config::MAX_TAP_SECONDS,
        max_probe = crate::config::MAX_PROBE_SECONDS,
        default_tile = DEFAULT_TILE_SECONDS,
    )
}

fn parse_u32(s: &str, what: &str) -> Result<u32, String> {
    s.parse::<u32>()
        .map_err(|_| format!("{what} must be a u32, got '{s}'"))
}

fn parse_u64(s: &str, what: &str) -> Result<u64, String> {
    s.parse::<u64>()
        .map_err(|_| format!("{what} must be a u64, got '{s}'"))
}

fn parse_f64(s: &str, what: &str) -> Result<f64, String> {
    s.parse::<f64>()
        .map_err(|_| format!("{what} must be a number, got '{s}'"))
}

fn take_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

/// Pure argv parser (argv[0] = program name). No I/O, no UI, no hooks.
pub fn parse_args(argv: &[String]) -> Result<CliRequest, String> {
    let mut modifier = ProbeModifier::Ctrl;
    let mut modifier_explicit = false;
    let mut rest: Vec<String> = Vec::new();
    let mut i = 1;
    while i < argv.len() {
        match argv[i].as_str() {
            "--ctrl" | "--modifier" | "--meta" => {
                let v = take_value(argv, &mut i, "--ctrl")?;
                modifier = ProbeModifier::parse(&v)?;
                modifier_explicit = true;
            }
            other if other.starts_with("--ctrl=") => {
                modifier = ProbeModifier::parse(other.trim_start_matches("--ctrl="))?;
                modifier_explicit = true;
            }
            other if other.starts_with("--meta=") => {
                modifier = ProbeModifier::parse(other.trim_start_matches("--meta="))?;
                modifier_explicit = true;
            }
            other if other.starts_with("--modifier=") => {
                modifier = ProbeModifier::parse(other.trim_start_matches("--modifier="))?;
                modifier_explicit = true;
            }
            _ => rest.push(argv[i].clone()),
        }
        i += 1;
    }
    let (cmd, args) = match rest.split_first() {
        None => {
            return Ok(CliRequest {
                modifier,
                modifier_explicit,
                command: Command::Preflight,
                may_mutate: false,
            });
        }
        Some((c, a)) => (c.as_str(), a),
    };
    let command = match cmd {
        "help" | "--help" | "-h" => {
            if !args.is_empty() {
                return Err("help takes no arguments".to_owned());
            }
            Command::Help
        }
        "check" | "preflight" => {
            if !args.is_empty() {
                return Err("usage: tiler-macos preflight".to_owned());
            }
            Command::Preflight
        }
        "ax-enumerate" => {
            let mut max_windows = crate::config::DEFAULT_MAX_WINDOWS;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--max-windows" => {
                        j += 1;
                        max_windows = parse_u64(
                            args.get(j).ok_or("--max-windows needs a value")?,
                            "--max-windows",
                        )? as usize;
                    }
                    other => return Err(format!("ax-enumerate: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::AxEnumerate { max_windows }
        }
        "ax-observe" => {
            let (pid, nonce, timeout_ms) = parse_owned_observe(args)?;
            Command::AxObserve {
                pid,
                nonce,
                timeout_ms,
            }
        }
        "ax-session" => {
            let mut seconds = DEFAULT_PROBE_SECONDS;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    other => return Err(format!("ax-session: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::AxSession { seconds }
        }
        "focus-session" => {
            let mut seconds = DEFAULT_PROBE_SECONDS;
            let mut appkit = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--appkit" => {
                        appkit = true;
                    }
                    other => return Err(format!("focus-session: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::FocusSession { seconds, appkit }
        }
        "focus-diagnose" => {
            let mut fallback = false;
            let mut appkit = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--fallback" => {
                        fallback = true;
                    }
                    "--appkit" => {
                        appkit = true;
                    }
                    other => return Err(format!("focus-diagnose: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::FocusDiagnose { fallback, appkit }
        }
        "ax-set-frame" => {
            let (pid, nonce, wid) = parse_owned_wid(args, "ax-set-frame")?;
            Command::AxSetFrame { pid, nonce, wid }
        }
        "ax-raise" => {
            let (pid, nonce, wid) = parse_owned_wid(args, "ax-raise")?;
            Command::AxRaise { pid, nonce, wid }
        }
        "input-tap" => {
            let mut seconds = DEFAULT_TAP_SECONDS;
            let mut suppress = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--suppress" => {
                        suppress = true;
                    }
                    other => return Err(format!("{cmd}: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::InputTap { seconds, suppress }
        }
        "input-session" => {
            // Bounded owned input fixture over the REAL native tile source:
            // explicit --route tap is mandatory, --stall-once-ms
            // (fault-injection leg provoking a real OS
            // timeout-disable, never a manual callback),
            // --direct-disable-hold-ms (DIRECT OS-disable plus
            // recovery proof with actual CGEventTapIsEnabled readbacks),
            // --direct-rearm (EXPLICIT fresh re-arm after an
            // intentional own-fault DIRECT disable: old guard drops without a
            // same-tap re-enable, fresh source installs on the same owner),
            // --disable-once (one-shot directly-disabled fault
            // with no fixture hold and no assumed notification kind; the leg
            // reports the actual recovery kind from the counters),
            // --physical-stall needs --stall-once-ms (awaits ONE
            // physical Ctrl+h press instead of a synthetic exact post, so the
            // stall consumes real HID load; recovery still re-proves
            // suppression synthetically),
            // --watchdog-only is 2..=5s with no helper/posts
            // (the dirty watchdog exit is the evidence).
            // --post-route session|hid selects the CG producer tap
            // (default session; hid is the fixture-only upstream
            // discriminator, same chords/owned window, no tier change).
            let mut seconds = crate::input_session::DEFAULT_INPUT_SECONDS;
            let mut route: Option<crate::input_session::InputSessionRoute> = None;
            let mut post_route = crate::input_session::PostRoute::Session;
            let mut stall_once_ms = 0u64;
            let mut physical_stall = false;
            let mut direct_disable_hold_ms = 0u64;
            let mut direct_rearm = false;
            let mut disable_once = false;
            let mut watchdog_only = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--route" => {
                        j += 1;
                        route = Some(crate::input_session::InputSessionRoute::parse(
                            args.get(j).ok_or("--route needs a value")?,
                        )?);
                    }
                    "--post-route" => {
                        j += 1;
                        post_route = crate::input_session::PostRoute::parse(
                            args.get(j).ok_or("--post-route needs a value")?,
                        )?;
                    }
                    "--stall-once-ms" => {
                        j += 1;
                        stall_once_ms = parse_u64(
                            args.get(j).ok_or("--stall-once-ms needs a value")?,
                            "--stall-once-ms",
                        )?;
                    }
                    "--direct-disable-hold-ms" => {
                        j += 1;
                        direct_disable_hold_ms = parse_u64(
                            args.get(j)
                                .ok_or("--direct-disable-hold-ms needs a value")?,
                            "--direct-disable-hold-ms",
                        )?;
                    }
                    "--watchdog-only" => {
                        watchdog_only = true;
                    }
                    "--physical-stall" => {
                        physical_stall = true;
                    }
                    "--direct-rearm" => {
                        direct_rearm = true;
                    }
                    "--disable-once" => {
                        disable_once = true;
                    }
                    other => return Err(format!("input-session: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::InputSession {
                seconds,
                route: route.ok_or("input-session needs --route tap")?,
                post_route,
                stall_once_ms,
                physical_stall,
                direct_disable_hold_ms,
                direct_rearm,
                disable_once,
                watchdog_only,
            }
        }
        "secure-input" => {
            if !args.is_empty() {
                return Err("usage: tiler-macos secure-input".to_owned());
            }
            Command::SecureInput
        }
        "spaces-diagnose" => {
            let mut wid: Option<u32> = None;
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--wid" => {
                        j += 1;
                        wid = Some(parse_u32(
                            args.get(j).ok_or("--wid needs a value")?,
                            "--wid",
                        )?);
                    }
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    other => return Err(format!("spaces-diagnose: unknown arg '{other}'")),
                }
                j += 1;
            }
            if nonce.is_some() && pid.is_none() {
                return Err("spaces-diagnose --nonce needs --pid".to_owned());
            }
            Command::SpacesDiagnose { wid, pid, nonce }
        }
        "cg-owned-windows" => {
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    other => return Err(format!("cg-owned-windows: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::CgOwnedWindows {
                pid: pid.ok_or("cg-owned-windows needs --pid")?,
                nonce: nonce.ok_or("cg-owned-windows needs --nonce")?,
            }
        }
        "spaces-move" | "spaces-restore" => {
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut wid: Option<u32> = None;
            let mut space: Option<u64> = None;
            let mut route = crate::spaces::SpaceMoveRoute::Direct;
            let mut route_seen = false;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    "--wid" => {
                        j += 1;
                        wid = Some(parse_u32(
                            args.get(j).ok_or("--wid needs a value")?,
                            "--wid",
                        )?);
                    }
                    "--space" => {
                        j += 1;
                        space = Some(parse_u64(
                            args.get(j).ok_or("--space needs a value")?,
                            "--space",
                        )?);
                    }
                    "--route" => {
                        j += 1;
                        route = crate::spaces::SpaceMoveRoute::parse(
                            args.get(j).ok_or("--route needs a value")?,
                        )?;
                        route_seen = true;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => return Err(format!("{cmd}: unknown arg '{other}'")),
                }
                j += 1;
            }
            let pid = pid.ok_or(format!("{cmd} needs --pid"))?;
            let nonce = nonce.ok_or(format!("{cmd} needs --nonce"))?;
            let wid = wid.ok_or(format!("{cmd} needs --wid"))?;
            let space = space.ok_or(format!("{cmd} needs --space"))?;
            if cmd == "spaces-move" {
                Command::SpacesMove {
                    pid,
                    nonce,
                    wid,
                    space,
                    route,
                    allow_untested,
                }
            } else {
                if route_seen {
                    return Err(
                        "spaces-restore takes no --route (independent restore is always direct)"
                            .to_owned(),
                    );
                }
                Command::SpacesRestore {
                    pid,
                    nonce,
                    wid,
                    space,
                    allow_untested,
                }
            }
        }
        "spaces-switch" => {
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut space: Option<u64> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    "--space" => {
                        j += 1;
                        space = Some(parse_u64(
                            args.get(j).ok_or("--space needs a value")?,
                            "--space",
                        )?);
                    }
                    other => return Err(format!("{cmd}: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::SpacesSwitch {
                pid: pid.ok_or("spaces-switch needs --pid")?,
                nonce: nonce.ok_or("spaces-switch needs --nonce")?,
                space: space.ok_or("spaces-switch needs --space")?,
            }
        }
        "spaces-create" => {
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut display = 0usize;
            let mut route = crate::spaces::SpaceCreateRoute::Unsupported;
            let mut route_seen = false;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    "--display" => {
                        j += 1;
                        display =
                            parse_u64(args.get(j).ok_or("--display needs a value")?, "--display")?
                                as usize;
                    }
                    "--route" => {
                        j += 1;
                        route = crate::spaces::SpaceCreateRoute::parse(
                            args.get(j).ok_or("--route needs a value")?,
                        )?;
                        route_seen = true;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => return Err(format!("{cmd}: unknown arg '{other}'")),
                }
                j += 1;
            }
            if route_seen && !allow_untested {
                return Err(
                    "spaces-create --route mission-control-ax requires --allow-untested".to_owned(),
                );
            }
            Command::SpacesCreate {
                pid: pid.ok_or("spaces-create needs --pid")?,
                nonce: nonce.ok_or("spaces-create needs --nonce")?,
                display,
                route,
                allow_untested,
            }
        }
        "spaces-destroy" => {
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut space: Option<u64> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    "--space" => {
                        j += 1;
                        space = Some(parse_u64(
                            args.get(j).ok_or("--space needs a value")?,
                            "--space",
                        )?);
                    }
                    other => return Err(format!("{cmd}: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::SpacesDestroy {
                pid: pid.ok_or("spaces-destroy needs --pid")?,
                nonce: nonce.ok_or("spaces-destroy needs --nonce")?,
                space: space.ok_or("spaces-destroy needs --space")?,
            }
        }
        "probe-spawn" => {
            let mut hung_ms = 0u64;
            let mut slow_ms = 0u64;
            let mut seconds = DEFAULT_PROBE_SECONDS;
            let mut fixed_size = false;
            let mut regular_policy = false;
            let mut close_window_ms = 0u64;
            let mut transient_panel_ms = 0u64;
            let mut transient_sheet_ms = 0u64;
            let mut space_join = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--hung-ms" => {
                        j += 1;
                        hung_ms =
                            parse_u64(args.get(j).ok_or("--hung-ms needs a value")?, "--hung-ms")?;
                    }
                    "--slow-ms" => {
                        j += 1;
                        slow_ms =
                            parse_u64(args.get(j).ok_or("--slow-ms needs a value")?, "--slow-ms")?;
                    }
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--fixed-size" => {
                        fixed_size = true;
                    }
                    "--regular-policy" => {
                        regular_policy = true;
                    }
                    "--close-window-ms" => {
                        j += 1;
                        close_window_ms = parse_u64(
                            args.get(j).ok_or("--close-window-ms needs a value")?,
                            "--close-window-ms",
                        )?;
                    }
                    "--transient-panel-ms" => {
                        j += 1;
                        transient_panel_ms = parse_u64(
                            args.get(j).ok_or("--transient-panel-ms needs a value")?,
                            "--transient-panel-ms",
                        )?;
                    }
                    "--transient-sheet-ms" => {
                        j += 1;
                        transient_sheet_ms = parse_u64(
                            args.get(j).ok_or("--transient-sheet-ms needs a value")?,
                            "--transient-sheet-ms",
                        )?;
                    }
                    "--space-join" => {
                        space_join = true;
                    }
                    other => return Err(format!("probe-spawn: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::ProbeSpawn {
                hung_ms,
                slow_ms,
                seconds,
                fixed_size,
                regular_policy,
                close_window_ms,
                transient_panel_ms,
                transient_sheet_ms,
                space_join,
            }
        }
        "probe-spawn-ls" => {
            // Same owned-helper argv as probe-spawn, launched as a fresh
            // Helper.app instance through LaunchServices (ordinary product
            // identity with launch date). Regular policy is inherent to
            // Helper.app, so --regular-policy refuses here instead of
            // implying a choice that does not exist on this path.
            let mut hung_ms = 0u64;
            let mut slow_ms = 0u64;
            let mut seconds = DEFAULT_PROBE_SECONDS;
            let mut fixed_size = false;
            let mut close_window_ms = 0u64;
            let mut transient_panel_ms = 0u64;
            let mut transient_sheet_ms = 0u64;
            let mut space_join = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--hung-ms" => {
                        j += 1;
                        hung_ms =
                            parse_u64(args.get(j).ok_or("--hung-ms needs a value")?, "--hung-ms")?;
                    }
                    "--slow-ms" => {
                        j += 1;
                        slow_ms =
                            parse_u64(args.get(j).ok_or("--slow-ms needs a value")?, "--slow-ms")?;
                    }
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--fixed-size" => {
                        fixed_size = true;
                    }
                    "--regular-policy" => {
                        return Err(
                            "probe-spawn-ls: --regular-policy is inherent (Helper.app is a regular bundle)"
                                .to_owned(),
                        );
                    }
                    "--close-window-ms" => {
                        j += 1;
                        close_window_ms = parse_u64(
                            args.get(j).ok_or("--close-window-ms needs a value")?,
                            "--close-window-ms",
                        )?;
                    }
                    "--transient-panel-ms" => {
                        j += 1;
                        transient_panel_ms = parse_u64(
                            args.get(j).ok_or("--transient-panel-ms needs a value")?,
                            "--transient-panel-ms",
                        )?;
                    }
                    "--transient-sheet-ms" => {
                        j += 1;
                        transient_sheet_ms = parse_u64(
                            args.get(j).ok_or("--transient-sheet-ms needs a value")?,
                            "--transient-sheet-ms",
                        )?;
                    }
                    "--space-join" => {
                        space_join = true;
                    }
                    other => return Err(format!("probe-spawn-ls: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::ProbeSpawnLs {
                hung_ms,
                slow_ms,
                seconds,
                fixed_size,
                close_window_ms,
                transient_panel_ms,
                transient_sheet_ms,
                space_join,
            }
        }
        "probe-stop" => {
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    other => return Err(format!("probe-stop: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::ProbeStop {
                pid: pid.ok_or("probe-stop needs --pid")?,
                nonce: nonce.ok_or("probe-stop needs --nonce")?,
            }
        }
        "owned-frame" => {
            let (pid, nonce, wid) = parse_owned_wid(args, "owned-frame")?;
            Command::OwnedFrame { pid, nonce, wid }
        }
        "owned-minimize" => {
            // Exactly one of --minimize / --restore (explicit, never a
            // default): minimize or restore one exact owned window.
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut wid: Option<u32> = None;
            let mut minimize: Option<bool> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    "--wid" => {
                        j += 1;
                        wid = Some(parse_u32(
                            args.get(j).ok_or("--wid needs a value")?,
                            "--wid",
                        )?);
                    }
                    "--minimize" => {
                        if minimize.is_some() {
                            return Err("owned-minimize needs exactly one of --minimize/--restore"
                                .to_owned());
                        }
                        minimize = Some(true);
                    }
                    "--restore" => {
                        if minimize.is_some() {
                            return Err("owned-minimize needs exactly one of --minimize/--restore"
                                .to_owned());
                        }
                        minimize = Some(false);
                    }
                    other => return Err(format!("owned-minimize: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::OwnedMinimize {
                pid: pid.ok_or("owned-minimize needs --pid")?,
                nonce: nonce.ok_or("owned-minimize needs --nonce")?,
                wid: wid.ok_or("owned-minimize needs --wid")?,
                minimize: minimize
                    .ok_or("owned-minimize needs exactly one of --minimize/--restore")?,
            }
        }
        "owned-fullscreen" => {
            // Exactly one of --enter / --exit (explicit, never a default):
            // enter or exit native fullscreen on one exact owned window.
            // Fixture-only preflight control; never a shipped feature.
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut wid: Option<u32> = None;
            let mut fullscreen: Option<bool> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    "--wid" => {
                        j += 1;
                        wid = Some(parse_u32(
                            args.get(j).ok_or("--wid needs a value")?,
                            "--wid",
                        )?);
                    }
                    "--enter" => {
                        if fullscreen.is_some() {
                            return Err(
                                "owned-fullscreen needs exactly one of --enter/--exit".to_owned()
                            );
                        }
                        fullscreen = Some(true);
                    }
                    "--exit" => {
                        if fullscreen.is_some() {
                            return Err(
                                "owned-fullscreen needs exactly one of --enter/--exit".to_owned()
                            );
                        }
                        fullscreen = Some(false);
                    }
                    other => return Err(format!("owned-fullscreen: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::OwnedFullscreen {
                pid: pid.ok_or("owned-fullscreen needs --pid")?,
                nonce: nonce.ok_or("owned-fullscreen needs --nonce")?,
                wid: wid.ok_or("owned-fullscreen needs --wid")?,
                fullscreen: fullscreen
                    .ok_or("owned-fullscreen needs exactly one of --enter/--exit")?,
            }
        }
        "owned-post" => {
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut chord: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    "--chord" => {
                        j += 1;
                        chord = Some(args.get(j).ok_or("--chord needs a value")?.clone());
                    }
                    other => return Err(format!("owned-post: unknown arg '{other}'")),
                }
                j += 1;
            }
            let chord = chord.ok_or("owned-post needs --chord")?;
            if crate::owned_control::resolve_chord(&chord).is_none() {
                return Err(format!("owned-post: unknown --chord '{chord}'"));
            }
            Command::OwnedPost {
                pid: pid.ok_or("owned-post needs --pid")?,
                nonce: nonce.ok_or("owned-post needs --nonce")?,
                chord,
            }
        }
        "owned-drag-post" => {
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut edge: Option<String> = None;
            let mut x: Option<String> = None;
            let mut y: Option<String> = None;
            let mut control = true;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    "--edge" => {
                        j += 1;
                        edge = Some(args.get(j).ok_or("--edge needs a value")?.clone());
                    }
                    "--x" => {
                        j += 1;
                        let raw = args.get(j).ok_or("--x needs a value")?;
                        parse_f64(raw, "--x")?;
                        x = Some(raw.clone());
                    }
                    "--y" => {
                        j += 1;
                        let raw = args.get(j).ok_or("--y needs a value")?;
                        parse_f64(raw, "--y")?;
                        y = Some(raw.clone());
                    }
                    "--plain" => {
                        control = false;
                    }
                    other => return Err(format!("owned-drag-post: unknown arg '{other}'")),
                }
                j += 1;
            }
            let edge = edge.ok_or("owned-drag-post needs --edge")?;
            if edge != "escape" && crate::synth::MouseEdge::parse(&edge).is_err() {
                return Err(format!(
                    "owned-drag-post: unknown --edge '{edge}' (expected down|drag|up|escape)"
                ));
            }
            Command::OwnedDragPost {
                pid: pid.ok_or("owned-drag-post needs --pid")?,
                nonce: nonce.ok_or("owned-drag-post needs --nonce")?,
                edge,
                x: x.ok_or("owned-drag-post needs --x")?,
                y: y.ok_or("owned-drag-post needs --y")?,
                control,
            }
        }
        "owned-cursor" => {
            let mut x: Option<String> = None;
            let mut y: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--x" => {
                        j += 1;
                        let raw = args.get(j).ok_or("--x needs a value")?;
                        parse_f64(raw, "--x")?;
                        x = Some(raw.clone());
                    }
                    "--y" => {
                        j += 1;
                        let raw = args.get(j).ok_or("--y needs a value")?;
                        parse_f64(raw, "--y")?;
                        y = Some(raw.clone());
                    }
                    other => return Err(format!("owned-cursor: unknown arg '{other}'")),
                }
                j += 1;
            }
            match (&x, &y) {
                (Some(_), None) | (None, Some(_)) => {
                    return Err("owned-cursor: --x and --y are required together".to_owned());
                }
                _ => {}
            }
            Command::OwnedCursor { x, y }
        }
        "owned-focus" => {
            let (pid, nonce, wid) = parse_owned_wid(args, "owned-focus")?;
            Command::OwnedFocus { pid, nonce, wid }
        }
        "textedit-post" => {
            // Diagnostic-only disposable TextEdit tap: the run-owned record
            // file binds (pid, wid, temp dir, token, nonce); the chord
            // vocabulary is exactly the owned-post set plus one
            // diagnostic-only `escape` (fixed keycode 53 flags 0, same-record
            // popover dismiss; never a new product arm) plus the stays,
            // trailing chords, and the bound relative/previous names (see
            // `resolve_textedit_chord`/`resolve_textedit_bound`).
            let mut record: Option<String> = None;
            let mut nonce: Option<String> = None;
            let mut chord: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--record" => {
                        j += 1;
                        record = Some(args.get(j).ok_or("--record needs a value")?.clone());
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    "--chord" => {
                        j += 1;
                        chord = Some(args.get(j).ok_or("--chord needs a value")?.clone());
                    }
                    other => return Err(format!("textedit-post: unknown arg '{other}'")),
                }
                j += 1;
            }
            let chord = chord.ok_or("textedit-post needs --chord")?;
            if crate::textedit_post::resolve_textedit_chord(&chord).is_none()
                && crate::textedit_post::resolve_textedit_bound(&chord).is_none()
            {
                return Err(format!("textedit-post: unknown --chord '{chord}'"));
            }
            Command::TextEditPost {
                record: record.ok_or("textedit-post needs --record")?,
                nonce: nonce.ok_or("textedit-post needs --nonce")?,
                chord,
            }
        }
        "textedit-grab-inspect" => {
            // Read-only grab-point inspection for the run-owned disposable
            // TextEdit document: same record/nonce gates as `textedit-post`
            // but no chord vocabulary and no posts on any path.
            let mut record: Option<String> = None;
            let mut nonce: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--record" => {
                        j += 1;
                        record = Some(args.get(j).ok_or("--record needs a value")?.clone());
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    other => return Err(format!("textedit-grab-inspect: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::TextEditGrabInspect {
                record: record.ok_or("textedit-grab-inspect needs --record")?,
                nonce: nonce.ok_or("textedit-grab-inspect needs --nonce")?,
            }
        }
        "textedit-close" => {
            // Diagnostic-only close of the run-owned disposable TextEdit
            // document: same record/nonce gates as `textedit-post` but no
            // chord vocabulary and no posts on any path (one exact AX
            // close-button press with AX-absence verification; a save
            // sheet stops with no dismiss).
            let mut record: Option<String> = None;
            let mut nonce: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--record" => {
                        j += 1;
                        record = Some(args.get(j).ok_or("--record needs a value")?.clone());
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    other => return Err(format!("textedit-close: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::TextEditClose {
                record: record.ok_or("textedit-close needs --record")?,
                nonce: nonce.ok_or("textedit-close needs --nonce")?,
            }
        }
        "fixture-post" => {
            // Development-only signed-fixture tap: the serve announcement
            // binds (socket, pid, nonce) and the presented nonce claim must
            // equal it; the chord vocabulary is the fixed product-armed
            // fixture set (directional focus/move, numbered selects and
            // send-follows, bound relative/previous selects - see
            // `resolve_fixture_chord`/`resolve_fixture_bound`).
            let parsed = parse_fixture_target(args, "fixture-post")?;
            let mut chord: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                if args[j] == "--chord" {
                    j += 1;
                    chord = Some(args.get(j).ok_or("--chord needs a value")?.clone());
                }
                j += 1;
            }
            let chord = chord.ok_or("fixture-post needs --chord")?;
            if crate::fixture_post::resolve_fixture_chord(&chord).is_none()
                && crate::fixture_post::resolve_fixture_bound(&chord).is_none()
            {
                return Err(format!("fixture-post: unknown --chord '{chord}'"));
            }
            Command::FixturePost {
                announcement: parsed.0,
                nonce: parsed.1,
                signer: parsed.2,
                caller: parsed.3,
                wid: parsed.4,
                chord,
            }
        }
        "fixture-focus" => {
            // Development-only signed-fixture focus: same
            // announcement/nonce/caller/wid identity as `fixture-post` but
            // no chord vocabulary and no posts on any path (one SLPS
            // dispatch with agreement proof).
            let parsed = parse_fixture_target(args, "fixture-focus")?;
            Command::FixtureFocus {
                announcement: parsed.0,
                nonce: parsed.1,
                signer: parsed.2,
                caller: parsed.3,
                wid: parsed.4,
            }
        }
        "fixture-zoom-press" => {
            // Development-only standalone zoom diagnostic: the serve
            // announcement arrives as a file (socket/pid/nonce source; the
            // nonce exchange over the socket proves the run live), plus the
            // selected caller id, the exact target wid, and the expected
            // designated requirement. Button-only vocabulary, no chords or
            // menu traversal; the native effect may be fullscreen.
            // All four flags required.
            let mut announcement_file: Option<String> = None;
            let mut caller: Option<String> = None;
            let mut wid: Option<u32> = None;
            let mut signer: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--announcement-file" => {
                        j += 1;
                        announcement_file = Some(
                            args.get(j)
                                .ok_or("--announcement-file needs a value")?
                                .clone(),
                        );
                    }
                    "--caller" => {
                        j += 1;
                        caller = Some(args.get(j).ok_or("--caller needs a value")?.clone());
                    }
                    "--wid" => {
                        j += 1;
                        wid = Some(parse_u32(
                            args.get(j).ok_or("--wid needs a value")?,
                            "--wid",
                        )?);
                    }
                    "--signer" => {
                        j += 1;
                        signer = Some(args.get(j).ok_or("--signer needs a value")?.clone());
                    }
                    other => return Err(format!("fixture-zoom-press: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::FixtureZoomPress {
                announcement_file: announcement_file
                    .ok_or("fixture-zoom-press needs --announcement-file")?,
                caller: caller.ok_or("fixture-zoom-press needs --caller")?,
                wid: wid.ok_or("fixture-zoom-press needs --wid")?,
                signer: signer.ok_or("fixture-zoom-press needs --signer")?,
            }
        }
        "fixture-menu-press" => {
            // Development-only standalone menu diagnostic: the serve
            // announcement arrives as a file (socket/pid/nonce source; the
            // nonce exchange over the socket proves the run live), plus the
            // selected caller id, the exact target wid, the fixed-vocabulary
            // item key, and the expected designated requirement. All five
            // flags required; the item key is validated here (exactly
            // zoom|fill|tile-left|tile-right|return), so unknown slots,
            // chords, or action vocabulary refuse at parse.
            let mut announcement_file: Option<String> = None;
            let mut caller: Option<String> = None;
            let mut wid: Option<u32> = None;
            let mut item: Option<String> = None;
            let mut signer: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--announcement-file" => {
                        j += 1;
                        announcement_file = Some(
                            args.get(j)
                                .ok_or("--announcement-file needs a value")?
                                .clone(),
                        );
                    }
                    "--caller" => {
                        j += 1;
                        caller = Some(args.get(j).ok_or("--caller needs a value")?.clone());
                    }
                    "--wid" => {
                        j += 1;
                        wid = Some(parse_u32(
                            args.get(j).ok_or("--wid needs a value")?,
                            "--wid",
                        )?);
                    }
                    "--item" => {
                        j += 1;
                        let raw = args.get(j).ok_or("--item needs a value")?;
                        crate::fixture_menu::parse_menu_item(raw)?;
                        item = Some(raw.clone());
                    }
                    "--signer" => {
                        j += 1;
                        signer = Some(args.get(j).ok_or("--signer needs a value")?.clone());
                    }
                    other => return Err(format!("fixture-menu-press: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::FixtureMenuPress {
                announcement_file: announcement_file
                    .ok_or("fixture-menu-press needs --announcement-file")?,
                caller: caller.ok_or("fixture-menu-press needs --caller")?,
                wid: wid.ok_or("fixture-menu-press needs --wid")?,
                item: item.ok_or("fixture-menu-press needs --item")?,
                signer: signer.ok_or("fixture-menu-press needs --signer")?,
            }
        }
        "fixture-frame-write" => {
            // Development-only standalone frame diagnostic: the serve
            // announcement arrives as a file (socket/pid/nonce source; the
            // nonce exchange over the socket proves the run live), plus the
            // selected caller id, the exact target wid, the requested
            // ordinary frame in screen points, and the expected designated
            // requirement. Frame-only vocabulary (no --chord, no button,
            // menu, or fullscreen flags). All eight flags required.
            let mut announcement_file: Option<String> = None;
            let mut caller: Option<String> = None;
            let mut wid: Option<u32> = None;
            let mut x: Option<String> = None;
            let mut y: Option<String> = None;
            let mut w: Option<String> = None;
            let mut h: Option<String> = None;
            let mut signer: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--announcement-file" => {
                        j += 1;
                        announcement_file = Some(
                            args.get(j)
                                .ok_or("--announcement-file needs a value")?
                                .clone(),
                        );
                    }
                    "--caller" => {
                        j += 1;
                        caller = Some(args.get(j).ok_or("--caller needs a value")?.clone());
                    }
                    "--wid" => {
                        j += 1;
                        wid = Some(parse_u32(
                            args.get(j).ok_or("--wid needs a value")?,
                            "--wid",
                        )?);
                    }
                    // Raw strings stay raw so `Command` keeps its `Eq`
                    // derive; values are validated numeric here and parsed
                    // to `f64` at dispatch. Same shape as `DragCli`.
                    "--x" => {
                        j += 1;
                        let raw = args.get(j).ok_or("--x needs a value")?;
                        x = Some(parse_f64(raw, "--x")?.to_string());
                    }
                    "--y" => {
                        j += 1;
                        let raw = args.get(j).ok_or("--y needs a value")?;
                        y = Some(parse_f64(raw, "--y")?.to_string());
                    }
                    "--width" => {
                        j += 1;
                        let raw = args.get(j).ok_or("--width needs a value")?;
                        w = Some(parse_f64(raw, "--width")?.to_string());
                    }
                    "--height" => {
                        j += 1;
                        let raw = args.get(j).ok_or("--height needs a value")?;
                        h = Some(parse_f64(raw, "--height")?.to_string());
                    }
                    "--signer" => {
                        j += 1;
                        signer = Some(args.get(j).ok_or("--signer needs a value")?.clone());
                    }
                    other => return Err(format!("fixture-frame-write: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::FixtureFrameWrite {
                announcement_file: announcement_file
                    .ok_or("fixture-frame-write needs --announcement-file")?,
                caller: caller.ok_or("fixture-frame-write needs --caller")?,
                wid: wid.ok_or("fixture-frame-write needs --wid")?,
                x: x.ok_or("fixture-frame-write needs --x")?,
                y: y.ok_or("fixture-frame-write needs --y")?,
                w: w.ok_or("fixture-frame-write needs --width")?,
                h: h.ok_or("fixture-frame-write needs --height")?,
                signer: signer.ok_or("fixture-frame-write needs --signer")?,
            }
        }
        "fixture-frame-sample" => {
            // Development-only read-only frame sampler: the serve
            // announcement arrives as a file (socket/pid/nonce source; the
            // nonce exchange over the socket proves the run live), plus the
            // selected caller id, the exact target wid, and the expected
            // designated requirement. Sample-only vocabulary (no --chord,
            // no button, menu, frame, or fullscreen flags). The four
            // identity flags are required; the three pacing bounds are
            // optional (defaults 5000ms/20ms/256) and range-refused by the
            // sampler module.
            let mut announcement_file: Option<String> = None;
            let mut caller: Option<String> = None;
            let mut wid: Option<u32> = None;
            let mut duration_ms = crate::fixture_sample::SAMPLE_DEFAULT_DURATION_MS;
            let mut interval_ms = crate::fixture_sample::SAMPLE_DEFAULT_INTERVAL_MS;
            let mut max_samples = crate::fixture_sample::SAMPLE_DEFAULT_MAX;
            let mut signer: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--announcement-file" => {
                        j += 1;
                        announcement_file = Some(
                            args.get(j)
                                .ok_or("--announcement-file needs a value")?
                                .clone(),
                        );
                    }
                    "--caller" => {
                        j += 1;
                        caller = Some(args.get(j).ok_or("--caller needs a value")?.clone());
                    }
                    "--wid" => {
                        j += 1;
                        wid = Some(parse_u32(
                            args.get(j).ok_or("--wid needs a value")?,
                            "--wid",
                        )?);
                    }
                    "--duration-ms" => {
                        j += 1;
                        duration_ms = parse_u64(
                            args.get(j).ok_or("--duration-ms needs a value")?,
                            "--duration-ms",
                        )?;
                    }
                    "--interval-ms" => {
                        j += 1;
                        interval_ms = parse_u64(
                            args.get(j).ok_or("--interval-ms needs a value")?,
                            "--interval-ms",
                        )?;
                    }
                    "--max-samples" => {
                        j += 1;
                        max_samples = parse_u64(
                            args.get(j).ok_or("--max-samples needs a value")?,
                            "--max-samples",
                        )?;
                    }
                    "--signer" => {
                        j += 1;
                        signer = Some(args.get(j).ok_or("--signer needs a value")?.clone());
                    }
                    other => return Err(format!("fixture-frame-sample: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::FixtureFrameSample {
                announcement_file: announcement_file
                    .ok_or("fixture-frame-sample needs --announcement-file")?,
                caller: caller.ok_or("fixture-frame-sample needs --caller")?,
                wid: wid.ok_or("fixture-frame-sample needs --wid")?,
                duration_ms,
                interval_ms,
                max_samples,
                signer: signer.ok_or("fixture-frame-sample needs --signer")?,
            }
        }
        "fixture-leg" => {
            // Development-only fixture leg: repeated `--chord` values (one
            // per owned window, in order), the expected designated
            // requirement, an optional bounded lifetime, and the product
            // preset (default Compatible: no holder writes; Authentic is an
            // explicit opt-in). Shapes only;
            // scope is fixed to the signed fixture bundle in the runner.
            let mut seconds = 90u64;
            let mut chords: Vec<String> = Vec::new();
            let mut preset = crate::input_policy::InputPreset::Compatible;
            let mut focus_follows_cursor = false;
            let mut hover_probe = false;
            let mut corrupt_intent_store = false;
            let mut signer: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--chord" => {
                        j += 1;
                        chords.push(args.get(j).ok_or("--chord needs a value")?.clone());
                    }
                    "--preset" => {
                        j += 1;
                        preset = crate::input_policy::InputPreset::parse(
                            args.get(j).ok_or("--preset needs a value")?,
                        )?;
                    }
                    "--signer" => {
                        j += 1;
                        signer = Some(args.get(j).ok_or("--signer needs a value")?.clone());
                    }
                    "--focus-follows-cursor" => {
                        focus_follows_cursor = true;
                    }
                    "--hover-probe" => {
                        hover_probe = true;
                    }
                    "--corrupt-intent-store" => {
                        corrupt_intent_store = true;
                    }
                    other => return Err(format!("fixture-leg: unknown arg '{other}'")),
                }
                j += 1;
            }
            if chords.is_empty() {
                return Err("fixture-leg needs at least one --chord".to_owned());
            }
            crate::fixture_leg::validate_burst_options(
                &chords,
                hover_probe || corrupt_intent_store || focus_follows_cursor,
            )?;
            if hover_probe && chords.len() < crate::fixture_hover::HOVER_MIN_WINDOWS {
                return Err(format!(
                    "fixture-leg --hover-probe needs at least {} --chord values (one tall anchor plus a stacked pair), got {}",
                    crate::fixture_hover::HOVER_MIN_WINDOWS,
                    chords.len()
                ));
            }
            for chord in &chords {
                if !matches!(
                    chord.as_str(),
                    crate::fixture_leg::DETACHED_FULLSCREEN_CHORD
                        | crate::fixture_leg::DETACHED_FOCUS_STAY_CHORD
                        | crate::fixture_leg::DETACHED_BORN_FULLSCREEN_CHORD
                ) && crate::fixture_leg::CompositeLeg::from_chord(chord).is_none()
                    && crate::fixture_leg::burst_mode(chord).is_none()
                    && crate::fixture_rapid::RapidKind::from_chord(chord).is_none()
                    && crate::live_leg::required_scope(chord).is_none()
                {
                    return Err(format!("fixture-leg: unknown --chord '{chord}'"));
                }
            }
            Command::FixtureLeg {
                seconds,
                chords,
                preset,
                focus_follows_cursor,
                hover_probe,
                corrupt_intent_store,
                signer: signer.ok_or("fixture-leg needs --signer")?,
            }
        }
        "fixture-restart" => {
            // Development-only guarded two-launch controller. Shape only:
            // the runner revalidates before any effect. Mode is explicit;
            // window and float defaults follow the mode (`--floats`: two
            // for M3, zero for M4, which refuses a nonzero value).
            let mut mode: Option<crate::fixture_restart::RestartMode> = None;
            let mut seconds = 90u64;
            let mut windows: Option<usize> = None;
            let mut floats: Option<usize> = None;
            let mut preset = crate::input_policy::InputPreset::Compatible;
            let mut signer: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--mode" => {
                        j += 1;
                        mode = Some(crate::fixture_restart::RestartMode::parse(
                            args.get(j).ok_or("--mode needs a value")?,
                        )?);
                    }
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--windows" => {
                        j += 1;
                        windows = Some(
                            usize::try_from(parse_u64(
                                args.get(j).ok_or("--windows needs a value")?,
                                "--windows",
                            )?)
                            .map_err(|_| "--windows is out of range".to_owned())?,
                        );
                    }
                    "--floats" => {
                        j += 1;
                        floats = Some(
                            usize::try_from(parse_u64(
                                args.get(j).ok_or("--floats needs a value")?,
                                "--floats",
                            )?)
                            .map_err(|_| "--floats is out of range".to_owned())?,
                        );
                    }
                    "--preset" => {
                        j += 1;
                        preset = crate::input_policy::InputPreset::parse(
                            args.get(j).ok_or("--preset needs a value")?,
                        )?;
                    }
                    "--signer" => {
                        j += 1;
                        signer = Some(args.get(j).ok_or("--signer needs a value")?.clone());
                    }
                    other => return Err(format!("fixture-restart: unknown arg '{other}'")),
                }
                j += 1;
            }
            let mode = mode.ok_or("fixture-restart needs --mode m3|m4")?;
            let windows = windows.unwrap_or(mode.default_windows());
            let floats = floats.unwrap_or(if mode == crate::fixture_restart::RestartMode::M3 {
                2
            } else {
                0
            });
            let signer = signer.ok_or("fixture-restart needs --signer")?;
            crate::fixture_restart::validate_restart_opts(
                &crate::fixture_restart::FixtureRestartOpts {
                    mode,
                    seconds,
                    windows,
                    floats,
                    preset,
                    modifier,
                    signer: signer.clone(),
                },
            )?;
            Command::FixtureRestart {
                mode,
                seconds,
                windows,
                floats,
                preset,
                modifier,
                signer,
            }
        }
        "owned-space-join" => {
            // No --wid: the helper acts solely on its own window; a caller
            // WID would be foreign-window selection and is refused by shape.
            let mut pid: Option<u32> = None;
            let mut nonce: Option<String> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--nonce" => {
                        j += 1;
                        nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
                    }
                    other => return Err(format!("owned-space-join: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::OwnedSpaceJoin {
                pid: pid.ok_or("owned-space-join needs --pid")?,
                nonce: nonce.ok_or("owned-space-join needs --nonce")?,
            }
        }
        "spaces-owned-recovery" => {
            // Bounded owned public recovery battery over two EXISTING SIDs:
            // never creates or destroys a Space. Both SIDs mandatory, budget
            // default 120 s (helper lifetime cap), explicit --allow-untested
            // opt-in per invocation (range/minimum enforced in the runner).
            let mut original: Option<u64> = None;
            let mut temp: Option<u64> = None;
            let mut seconds = crate::config::MAX_PROBE_SECONDS;
            let mut allow_untested = false;
            let mut probe_direct = false;
            let mut probe_bridged = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--original" => {
                        j += 1;
                        original = Some(parse_u64(
                            args.get(j).ok_or("--original needs a value")?,
                            "--original",
                        )?);
                    }
                    "--temp" => {
                        j += 1;
                        temp = Some(parse_u64(
                            args.get(j).ok_or("--temp needs a value")?,
                            "--temp",
                        )?);
                    }
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    "--probe-direct" => {
                        probe_direct = true;
                    }
                    "--probe-bridged" => {
                        probe_bridged = true;
                    }
                    other => return Err(format!("spaces-owned-recovery: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::SpacesOwnedRecovery {
                original: original.ok_or("spaces-owned-recovery needs --original")?,
                temp: temp.ok_or("spaces-owned-recovery needs --temp")?,
                seconds,
                allow_untested,
                probe_direct,
                probe_bridged,
            }
        }
        "spaces-bindings" => {
            if !args.is_empty() {
                return Err(format!("spaces-bindings: unknown arg '{}'", args[0]));
            }
            Command::SpacesBindings
        }
        "spaces-desktop-apply" => {
            // Explicit Authentic Desktop-N enable with owned preimages.
            // --count selects Desktops 1..=N (default 9: numbered
            // select/send); explicit per invocation, never at startup.
            let mut count = crate::desktop_shortcuts::DEFAULT_APPLY_COUNT;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--count" => {
                        j += 1;
                        count = parse_u32(args.get(j).ok_or("--count needs a value")?, "--count")?;
                    }
                    other => return Err(format!("spaces-desktop-apply: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::SpacesDesktopApply { count }
        }
        "spaces-desktop-revert" => {
            if !args.is_empty() {
                return Err(format!("spaces-desktop-revert: unknown arg '{}'", args[0]));
            }
            Command::SpacesDesktopRevert
        }
        "spaces-desktop-status" => {
            if !args.is_empty() {
                return Err(format!("spaces-desktop-status: unknown arg '{}'", args[0]));
            }
            Command::SpacesDesktopStatus
        }
        "spaces-switch-probe" => {
            // Bounded switch comparison over two EXISTING SIDs: never
            // creates or destroys a Space, performs no SLS move.
            let mut original: Option<u64> = None;
            let mut temp: Option<u64> = None;
            let mut seconds = crate::config::MAX_PROBE_SECONDS;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--original" => {
                        j += 1;
                        original = Some(parse_u64(
                            args.get(j).ok_or("--original needs a value")?,
                            "--original",
                        )?);
                    }
                    "--temp" => {
                        j += 1;
                        temp = Some(parse_u64(
                            args.get(j).ok_or("--temp needs a value")?,
                            "--temp",
                        )?);
                    }
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => return Err(format!("spaces-switch-probe: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::SpacesSwitchProbe {
                original: original.ok_or("spaces-switch-probe needs --original")?,
                temp: temp.ok_or("spaces-switch-probe needs --temp")?,
                seconds,
                allow_untested,
            }
        }
        "spaces-drag-transfer" => {
            // Bounded owned titlebar-drag transfer: either over two
            // EXISTING SIDs (--temp SID: creates/destroys no Space,
            // performs no SLS move, writes no preferences) or with exactly
            // one internally created temp (--temporary: the baseline must
            // read exactly [original] on the display; ONLY the created
            // temp is removed afterwards). --temp and --temporary are
            // mutually exclusive. --numbered posts the configured
            // Desktop-N chords for the SLS ordinals (default: arrows).
            let mut original: Option<u64> = None;
            let mut temp: Option<u64> = None;
            let mut temporary = false;
            let mut seconds = crate::config::MAX_PROBE_SECONDS;
            let mut allow_untested = false;
            let mut numbered = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--original" => {
                        j += 1;
                        original = Some(parse_u64(
                            args.get(j).ok_or("--original needs a value")?,
                            "--original",
                        )?);
                    }
                    "--temp" => {
                        j += 1;
                        temp = Some(parse_u64(
                            args.get(j).ok_or("--temp needs a value")?,
                            "--temp",
                        )?);
                    }
                    "--temporary" => {
                        temporary = true;
                    }
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    "--numbered" => {
                        numbered = true;
                    }
                    other => return Err(format!("spaces-drag-transfer: unknown arg '{other}'")),
                }
                j += 1;
            }
            if temporary && temp.is_some() {
                return Err("spaces-drag-transfer: --temp and --temporary are exclusive".to_owned());
            }
            if !temporary && temp.is_none() {
                return Err("spaces-drag-transfer needs --temp or --temporary".to_owned());
            }
            Command::SpacesDragTransfer {
                original: original.ok_or("spaces-drag-transfer needs --original")?,
                temp,
                seconds,
                allow_untested,
                numbered,
            }
        }
        "drag-diag-chord" => {
            // User-run chord-only diagnostic: countdown, then exactly one
            // Ctrl+Right down/up through the transfer-identical HID path.
            // No helper, no ownership: the user physically holds the
            // TextEdit titlebar. --untagged posts without the own-switch
            // tag (tap-consumption discriminator, cheap).
            let mut countdown = crate::space_drag_diag::DEFAULT_COUNTDOWN_SECS;
            let mut untagged = false;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--countdown" => {
                        j += 1;
                        let raw = parse_u64(
                            args.get(j).ok_or("--countdown needs a value")?,
                            "--countdown",
                        )?;
                        countdown = crate::space_drag_diag::validate_countdown(raw)
                            .map_err(|e| format!("drag-diag-chord: {e}"))?;
                    }
                    "--untagged" => {
                        untagged = true;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => return Err(format!("drag-diag-chord: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::DragDiagChord {
                countdown,
                untagged,
                allow_untested,
            }
        }
        "drag-diag-hold" => {
            // User-run hold-only diagnostic: countdown while the user
            // positions the real cursor, capture once, guard, mouse down
            // plus the small executor drag, bounded hold (default 6 s, cap
            // 15 s) for the user's REAL Ctrl+Right, guaranteed same-point
            // mouse-up.
            let mut countdown = crate::space_drag_diag::DEFAULT_COUNTDOWN_SECS;
            let mut hold_secs = crate::space_drag_diag::DEFAULT_HOLD_SECS;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--countdown" => {
                        j += 1;
                        let raw = parse_u64(
                            args.get(j).ok_or("--countdown needs a value")?,
                            "--countdown",
                        )?;
                        countdown = crate::space_drag_diag::validate_countdown(raw)
                            .map_err(|e| format!("drag-diag-hold: {e}"))?;
                    }
                    "--hold-secs" => {
                        j += 1;
                        let raw = parse_u64(
                            args.get(j).ok_or("--hold-secs needs a value")?,
                            "--hold-secs",
                        )?;
                        hold_secs = crate::space_drag_diag::validate_hold(raw)
                            .map_err(|e| format!("drag-diag-hold: {e}"))?;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => return Err(format!("drag-diag-hold: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::DragDiagHold {
                countdown,
                hold_secs,
                allow_untested,
            }
        }
        "drag-diag-full" => {
            // User-run full synthetic drag/chord/release at the captured
            // cursor point: normal tagged Ctrl+Right, or the Amethyst
            // Desktop-N sequence with --amethyst (configured chord read
            // live, refused when disabled/unknown — never a settings
            // write; --desktop selects it, default 2). --untagged is only
            // meaningful without --amethyst (Amethyst is untagged by
            // construction).
            let mut countdown = crate::space_drag_diag::DEFAULT_COUNTDOWN_SECS;
            let mut amethyst = false;
            let mut desktop = crate::space_drag_diag::DEFAULT_AMETHYST_DESKTOP;
            let mut untagged = false;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--countdown" => {
                        j += 1;
                        let raw = parse_u64(
                            args.get(j).ok_or("--countdown needs a value")?,
                            "--countdown",
                        )?;
                        countdown = crate::space_drag_diag::validate_countdown(raw)
                            .map_err(|e| format!("drag-diag-full: {e}"))?;
                    }
                    "--amethyst" => {
                        amethyst = true;
                    }
                    "--desktop" => {
                        j += 1;
                        let raw =
                            parse_u32(args.get(j).ok_or("--desktop needs a value")?, "--desktop")?;
                        desktop = crate::space_drag_diag::validate_desktop(raw)
                            .map_err(|e| format!("drag-diag-full: {e}"))?;
                    }
                    "--untagged" => {
                        untagged = true;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => return Err(format!("drag-diag-full: unknown arg '{other}'")),
                }
                j += 1;
            }
            if !amethyst && desktop != crate::space_drag_diag::DEFAULT_AMETHYST_DESKTOP {
                return Err("drag-diag-full: --desktop needs --amethyst".to_owned());
            }
            if amethyst && untagged {
                return Err(
                    "drag-diag-full: --untagged is redundant with --amethyst (untagged by construction)"
                        .to_owned(),
                );
            }
            Command::DragDiagFull {
                countdown,
                amethyst,
                desktop,
                untagged,
                allow_untested,
            }
        }
        "tile" => {
            // Tile session: explicit `--user-start` plus a product selection
            // are mandatory — either a non-empty `--scope` allowlist or
            // `--unscoped` (mutually exclusive). The tap is the product
            // input route, and the preset selects Authentic (consume exact
            // supported chords) or Compatible (leave known conflicts to
            // macOS). Modifier/preset resolve CLI-over-settings-file in
            // `main` (explicitness rides along); exclusions are CLI or file.
            // Scoped lifetimes stay finite; unscoped `--seconds 0` runs
            // unbounded. Desktop-N shortcut changes require explicit Apply.
            let mut user_start = false;
            let mut scopes: Vec<String> = Vec::new();
            let mut seconds = DEFAULT_TILE_SECONDS;
            let mut input = TileInput::default();
            let mut preset = crate::input_policy::InputPreset::default();
            let mut preset_explicit = false;
            let mut unscoped = false;
            let mut excluded: Vec<String> = Vec::new();
            let mut diag_stay: Option<u8> = None;
            let mut diag_trailing_click = false;
            let mut focus_follows_cursor = false;
            let mut log = crate::tile::TileLogLevel::default();
            let mut run_dir: Option<String> = None;
            let mut fixture_owned_spaces: Vec<u64> = Vec::new();
            let mut fixture_starting_space: Option<u64> = None;
            let mut border = crate::dev_selection::BorderCli::default();
            let mut pager_highlight = crate::dev_selection::PagerHighlightCli::default();
            let mut drag = crate::drag_drop::DragCli::default();
            let mut indicator = crate::workspace_indicator::IndicatorCli::default();
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--user-start" => {
                        user_start = true;
                    }
                    "--scope" => {
                        j += 1;
                        scopes.push(args.get(j).ok_or("--scope needs a value")?.clone());
                    }
                    "--unscoped" => {
                        unscoped = true;
                    }
                    "--exclude" => {
                        j += 1;
                        excluded.push(args.get(j).ok_or("--exclude needs a value")?.clone());
                    }
                    "--diag-stay-index" => {
                        j += 1;
                        let raw = parse_u32(
                            args.get(j).ok_or("--diag-stay-index needs a value")?,
                            "--diag-stay-index",
                        )?;
                        diag_stay = Some(u8::try_from(raw).map_err(|_| {
                            format!("--diag-stay-index must be 1 or 2, got '{raw}'")
                        })?);
                    }
                    "--diag-trailing-click" => {
                        diag_trailing_click = true;
                    }
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--input" => {
                        j += 1;
                        input = TileInput::parse(args.get(j).ok_or("--input needs a value")?)?;
                    }
                    "--preset" => {
                        j += 1;
                        preset = crate::input_policy::InputPreset::parse(
                            args.get(j).ok_or("--preset needs a value")?,
                        )?;
                        preset_explicit = true;
                    }
                    "--log" => {
                        j += 1;
                        log = crate::tile::TileLogLevel::parse(
                            args.get(j).ok_or("--log needs a value")?,
                        )?;
                    }
                    "--run-dir" => {
                        j += 1;
                        run_dir = Some(args.get(j).ok_or("--run-dir needs a value")?.clone());
                    }
                    "--fixture-owned-space" => {
                        j += 1;
                        fixture_owned_spaces.push(crate::fixture_gate::parse_gate_sid(
                            args.get(j).ok_or("--fixture-owned-space needs a value")?,
                            "--fixture-owned-space",
                        )?);
                    }
                    "--fixture-starting-space" => {
                        j += 1;
                        if fixture_starting_space.is_some() {
                            return Err(
                                "tile: --fixture-starting-space repeats; one starting SID only"
                                    .to_owned(),
                            );
                        }
                        fixture_starting_space = Some(crate::fixture_gate::parse_gate_sid(
                            args.get(j)
                                .ok_or("--fixture-starting-space needs a value")?,
                            "--fixture-starting-space",
                        )?);
                    }
                    "--no-active-border" => {
                        border.enabled = Some(false);
                    }
                    "--active-border-width" => {
                        j += 1;
                        border.width = Some(
                            args.get(j)
                                .ok_or("--active-border-width needs a value")?
                                .clone(),
                        );
                    }
                    "--active-border-gap" => {
                        j += 1;
                        border.gap = Some(
                            args.get(j)
                                .ok_or("--active-border-gap needs a value")?
                                .clone(),
                        );
                    }
                    "--active-border-radius" => {
                        j += 1;
                        border.radius = Some(
                            args.get(j)
                                .ok_or("--active-border-radius needs a value")?
                                .clone(),
                        );
                    }
                    "--active-border-color" => {
                        j += 1;
                        border.color = Some(
                            args.get(j)
                                .ok_or("--active-border-color needs a value")?
                                .clone(),
                        );
                    }
                    "--active-border-theme" => {
                        border.use_theme = Some(true);
                    }
                    "--no-active-border-theme" => {
                        border.use_theme = Some(false);
                    }
                    "--pager-highlight-color" => {
                        j += 1;
                        pager_highlight.color = Some(
                            args.get(j)
                                .ok_or("--pager-highlight-color needs a value")?
                                .clone(),
                        );
                    }
                    "--pager-highlight-theme" => {
                        pager_highlight.use_theme = Some(true);
                    }
                    "--no-pager-highlight-theme" => {
                        pager_highlight.use_theme = Some(false);
                    }
                    "--no-drag-preview" => {
                        drag.enabled = Some(false);
                    }
                    "--drag-preview-color" => {
                        j += 1;
                        drag.color = Some(
                            args.get(j)
                                .ok_or("--drag-preview-color needs a value")?
                                .clone(),
                        );
                    }
                    "--workspace-indicator" => {
                        j += 1;
                        indicator.mode = Some(crate::workspace_indicator::IndicatorMode::parse(
                            args.get(j).ok_or("--workspace-indicator needs a value")?,
                        )?);
                    }
                    "--workspace-indicator-icons" => {
                        indicator.icons = Some(true);
                    }
                    "--no-workspace-indicator-icons" => {
                        indicator.icons = Some(false);
                    }
                    "--focus-follows-cursor" => {
                        focus_follows_cursor = true;
                    }
                    other => return Err(format!("tile: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::Tile {
                user_start,
                scopes,
                seconds,
                input,
                preset,
                preset_explicit,
                unscoped,
                excluded,
                log,
                run_dir,
                fixture_owned_spaces,
                fixture_starting_space,
                border,
                pager_highlight,
                drag,
                indicator,
                focus_follows_cursor,
                diag_stay,
                diag_trailing_click,
            }
        }
        "workspace-indicator-status" => {
            // Read-only indicator dump: fresh user row plus per-row
            // occupancy (counts/ordinals only). No status item is created,
            // nothing is written.
            if !args.is_empty() {
                return Err("usage: tiler-macos workspace-indicator-status".to_owned());
            }
            Command::WorkspaceIndicatorStatus
        }
        "workspace-indicator-proof" => {
            // Bounded live proof over the PRODUCTION indicator guard (same
            // status item, segments, bindings, and guarded drain): the
            // 120 s default and 60 s floor leave the leg battery plus
            // cleanup reserve inside the run budget. Display defaults to
            // 0 (the product single-display rule — nonzero refuses).
            // Explicit --allow-untested opt-in per invocation (the runner
            // refuses without it; no default mutation).
            let mut seconds = crate::config::MAX_PROBE_SECONDS;
            let mut display = 0usize;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--display" => {
                        j += 1;
                        display =
                            parse_u64(args.get(j).ok_or("--display needs a value")?, "--display")?
                                as usize;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => {
                        return Err(format!("workspace-indicator-proof: unknown arg '{other}'"));
                    }
                }
                j += 1;
            }
            Command::WorkspaceIndicatorProof {
                seconds,
                display,
                allow_untested,
            }
        }
        "spaces-session" => {
            let mut seconds = DEFAULT_PROBE_SECONDS;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => return Err(format!("spaces-session: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::SpacesSession {
                seconds,
                allow_untested,
            }
        }
        "border-session" => {
            // Bounded cross-process carrier fixture: the owned AppKit
            // carrier lives on the calling (main) thread while a SEPARATE
            // owned helper process owns the target window. `--seconds`
            // (default 60, 30..=120) is the enforced real deadline, and
            // `--regular-policy` opts the HELPER into regular activation
            // (the controller stays accessory/nonactivating).
            let mut seconds = crate::border_session::DEFAULT_BORDER_SECONDS;
            let mut regular_policy = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--regular-policy" => {
                        regular_policy = true;
                    }
                    other => return Err(format!("border-session: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::BorderSession {
                seconds,
                regular_policy,
            }
        }
        "group-underlay-session" => {
            // Bounded cross-process underlay fixture: the owned AppKit
            // fill panel lives on the calling (main) thread while THREE
            // owned helpers (two members + one nonmember receipt) own
            // their windows in separate processes. `--seconds`
            // (default 75, 45..=90) is the enforced real deadline.
            let mut seconds = crate::group_underlay_session::DEFAULT_UNDERLAY_SECONDS;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    other => {
                        return Err(format!("group-underlay-session: unknown arg '{other}'"));
                    }
                }
                j += 1;
            }
            Command::GroupUnderlaySession { seconds }
        }
        "mc-inspect" => {
            // Read-only Mission Control inspection: no launch, no writes.
            if !args.is_empty() {
                return Err("usage: tiler-macos mc-inspect".to_owned());
            }
            Command::McInspect
        }
        "mc-tree" => {
            // Read-only shell AX tree dump (route discovery): no launch,
            // no writes, no synthetic events. `--labels` opts into
            // AXTitle/AXDescription strings for the exact shell bundles.
            let mut labels = false;
            for arg in args {
                match arg.as_str() {
                    "--labels" => labels = true,
                    other => return Err(format!("mc-tree: unknown arg '{other}'")),
                }
            }
            Command::McTree { labels }
        }
        "proc-identity" => {
            // Read-only identity join: one target pid (bundle/launch-date
            // read, no auth needed) plus this observer's own audit ids.
            // Refuses pid 0/1 like the other identity reads.
            let mut pid: Option<u32> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    other => return Err(format!("proc-identity: unknown arg '{other}'")),
                }
                j += 1;
            }
            let pid = pid.ok_or("proc-identity needs --pid")?;
            if pid <= 1 {
                return Err("proc-identity refuses pid 0/1".to_owned());
            }
            Command::ProcIdentity { pid }
        }
        "mc-lifecycle" => {
            // Bounded temp-Space lifecycle: explicit --allow-untested opt-in
            // per invocation (no default mutation); --display selects the
            // SLS row index (default 0). The 60s default and 45s floor leave
            // a 15s cleanup reserve inside the run budget.
            let mut seconds = 60u64;
            let mut display = 0usize;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--display" => {
                        j += 1;
                        display =
                            parse_u64(args.get(j).ok_or("--display needs a value")?, "--display")?
                                as usize;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => return Err(format!("mc-lifecycle: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::McLifecycle {
                seconds,
                display,
                allow_untested,
            }
        }
        "mc-recover" => {
            // Bounded recovery for one previously adopted temp: the caller
            // names the adopted temp and the preimage original; the runner
            // adopts ONLY the exact ordered [original, temp] topology on
            // the display, goes back to the original, and removes ONLY that
            // temp when the strict gates prove clear. Never creates a
            // Space; explicit --allow-untested opt-in per invocation.
            let mut temp: Option<u64> = None;
            let mut original: Option<u64> = None;
            let mut seconds = 60u64;
            let mut display = 0usize;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--temp" => {
                        j += 1;
                        temp = Some(parse_u64(
                            args.get(j).ok_or("--temp needs a value")?,
                            "--temp",
                        )?);
                    }
                    "--original" => {
                        j += 1;
                        original = Some(parse_u64(
                            args.get(j).ok_or("--original needs a value")?,
                            "--original",
                        )?);
                    }
                    "--seconds" => {
                        j += 1;
                        seconds =
                            parse_u64(args.get(j).ok_or("--seconds needs a value")?, "--seconds")?;
                    }
                    "--display" => {
                        j += 1;
                        display =
                            parse_u64(args.get(j).ok_or("--display needs a value")?, "--display")?
                                as usize;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => return Err(format!("mc-recover: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::McRecover {
                temp: temp.ok_or("mc-recover needs --temp")?,
                original: original.ok_or("mc-recover needs --original")?,
                seconds,
                display,
                allow_untested,
            }
        }
        "mc-members" => {
            // Read-only Space-members inspection: one mandatory --space
            // SID; every live member reported with identity/geometry/
            // membership, no writes on any path.
            let mut space: Option<u64> = None;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--space" => {
                        j += 1;
                        space = Some(parse_u64(
                            args.get(j).ok_or("--space needs a value")?,
                            "--space",
                        )?);
                    }
                    other => return Err(format!("mc-members: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::McMembers {
                space: space.ok_or("mc-members needs --space")?,
            }
        }
        "mc-restore-frontmost" => {
            // Guarded Ghostty-only frontmost restoration: the caller names
            // the exact captured original (PID, WID, Space); the runner
            // activates ONLY that PID when its live bundle reads exactly
            // com.mitchellh.ghostty, the Space is current, and every
            // post readback agrees. Never a general arbitrary-window API:
            // non-Ghostty bundles always refuse, and only one public
            // activation is ever sent (no keystrokes, no window writes).
            let mut pid: Option<u32> = None;
            let mut wid: Option<u32> = None;
            let mut space: Option<u64> = None;
            let mut display = 0usize;
            let mut allow_untested = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--pid" => {
                        j += 1;
                        pid = Some(parse_u32(
                            args.get(j).ok_or("--pid needs a value")?,
                            "--pid",
                        )?);
                    }
                    "--wid" => {
                        j += 1;
                        wid = Some(parse_u32(
                            args.get(j).ok_or("--wid needs a value")?,
                            "--wid",
                        )?);
                    }
                    "--space" => {
                        j += 1;
                        space = Some(parse_u64(
                            args.get(j).ok_or("--space needs a value")?,
                            "--space",
                        )?);
                    }
                    "--display" => {
                        j += 1;
                        display =
                            parse_u64(args.get(j).ok_or("--display needs a value")?, "--display")?
                                as usize;
                    }
                    "--allow-untested" => {
                        allow_untested = true;
                    }
                    other => return Err(format!("mc-restore-frontmost: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::McRestoreFrontmost {
                pid: pid.ok_or("mc-restore-frontmost needs --pid")?,
                wid: wid.ok_or("mc-restore-frontmost needs --wid")?,
                space: space.ok_or("mc-restore-frontmost needs --space")?,
                display,
                allow_untested,
            }
        }
        "mc-remove-empty" => {
            let mut space = None;
            let mut allow_untested = false;
            let mut owned_receipt = false;
            let mut verify_restored = false;
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--space" => {
                        j += 1;
                        space = Some(parse_u64(
                            args.get(j).ok_or("--space needs a value")?,
                            "--space",
                        )?);
                    }
                    "--allow-untested" => allow_untested = true,
                    "--owned-receipt" => owned_receipt = true,
                    "--verify-restored" => verify_restored = true,
                    other => return Err(format!("mc-remove-empty: unknown arg '{other}'")),
                }
                j += 1;
            }
            let space = space
                .filter(|sid| *sid != 0)
                .ok_or("mc-remove-empty needs nonzero --space")?;
            if !allow_untested {
                return Err("mc-remove-empty needs --allow-untested".to_owned());
            }
            if verify_restored && !owned_receipt {
                return Err("--verify-restored needs --owned-receipt".to_owned());
            }
            if owned_receipt {
                Command::McRemoveOwnedEmpty {
                    space,
                    allow_untested,
                    verify_restored,
                }
            } else {
                Command::McRemoveEmpty {
                    space,
                    allow_untested,
                }
            }
        }
        "spaces-select" => {
            let mut display = 0;
            let mut actions = Vec::new();
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--display" => {
                        j += 1;
                        display =
                            parse_u32(args.get(j).ok_or("--display needs a value")?, "--display")?
                                as usize;
                    }
                    "--action" => {
                        j += 1;
                        let id = args.get(j).ok_or("--action needs a value")?;
                        let action = crate::workspace_input::parse_workspace_action(id)
                            .ok_or("unknown workspace action ID")?;
                        if !matches!(
                            action,
                            crate::runtime_types::InputSemanticAction::WorkspaceSelect { .. }
                                | crate::runtime_types::InputSemanticAction::WorkspaceRelative { .. }
                                | crate::runtime_types::InputSemanticAction::WorkspacePrevious
                        ) {
                            return Err("spaces-select refuses non-select actions".to_owned());
                        }
                        actions.push(action);
                    }
                    other => return Err(format!("spaces-select: unknown arg '{other}'")),
                }
                j += 1;
            }
            if actions.is_empty() || actions.len() > 16 {
                return Err("spaces-select needs 1..=16 --action IDs".to_owned());
            }
            Command::SpacesSelect { display, actions }
        }
        "cg-inspect" => {
            if !args.is_empty() {
                return Err("cg-inspect takes no arguments".to_owned());
            }
            Command::CgInspect
        }
        "cg-diff" => {
            // Read-only protected-window baseline compare for standalone
            // live legs: pure before/after file compare over title-free
            // `cg-inspect` dumps (no window-server touch, no AX, no writes).
            // `--benign-pid` is explicit operator-verified owner input,
            // repeatable: only an offscreen same-pid replacement at
            // identical layer/bounds for a listed pid classifies as benign
            // host churn. Anything else stays drift.
            let mut before: Option<String> = None;
            let mut after: Option<String> = None;
            let mut benign_pids: Vec<u32> = Vec::new();
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--before" => {
                        j += 1;
                        before = Some(args.get(j).ok_or("--before needs a value")?.clone());
                    }
                    "--after" => {
                        j += 1;
                        after = Some(args.get(j).ok_or("--after needs a value")?.clone());
                    }
                    "--benign-pid" => {
                        j += 1;
                        benign_pids.push(parse_u32(
                            args.get(j).ok_or("--benign-pid needs a value")?,
                            "--benign-pid",
                        )?);
                    }
                    other => return Err(format!("cg-diff: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::CgDiff {
                before: before.ok_or("cg-diff needs --before")?,
                after: after.ok_or("cg-diff needs --after")?,
                benign_pids,
            }
        }
        "cursor-probe" => {
            if !args.is_empty() {
                return Err("cursor-probe takes no arguments".to_owned());
            }
            Command::CursorProbe
        }
        "spaces-grab-diagnose" => {
            if !args.is_empty() {
                return Err("spaces-grab-diagnose takes no arguments".to_owned());
            }
            Command::SpacesGrabDiagnose
        }
        "scope-inspect" => {
            // Read-only scoped metadata for named apps: non-empty --scope
            // allowlist mandatory; no writes on any path.
            let mut scopes: Vec<String> = Vec::new();
            let mut j = 0;
            while j < args.len() {
                match args[j].as_str() {
                    "--scope" => {
                        j += 1;
                        scopes.push(args.get(j).ok_or("--scope needs a value")?.clone());
                    }
                    other => return Err(format!("scope-inspect: unknown arg '{other}'")),
                }
                j += 1;
            }
            Command::ScopeInspect { scopes }
        }
        other => return Err(format!("unknown command '{other}' (try: help)")),
    };
    let may_mutate = !matches!(
        command,
        Command::Help
            | Command::Preflight
            | Command::AxEnumerate { .. }
            | Command::FocusDiagnose { .. }
            | Command::SecureInput
            | Command::SpacesDiagnose { .. }
            | Command::SpacesBindings
            | Command::SpacesDesktopStatus
            | Command::TextEditGrabInspect { .. }
            | Command::CgOwnedWindows { .. }
            | Command::CgInspect
            | Command::CursorProbe
            | Command::CgDiff { .. }
            | Command::OwnedFrame { .. }
            | Command::FixtureFrameSample { .. }
            | Command::ScopeInspect { .. }
            | Command::McInspect
            | Command::McTree { .. }
            | Command::ProcIdentity { .. }
            | Command::WorkspaceIndicatorStatus
            | Command::McMembers { .. }
            | Command::McRemoveOwnedEmpty {
                verify_restored: true,
                ..
            }
    );
    Ok(CliRequest {
        modifier,
        modifier_explicit,
        command,
        may_mutate,
    })
}

fn parse_owned_observe(args: &[String]) -> Result<(u32, String, u64), String> {
    let mut pid: Option<u32> = None;
    let mut nonce: Option<String> = None;
    let mut timeout_ms = DEFAULT_AX_TIMEOUT_MS;
    let mut j = 0;
    while j < args.len() {
        match args[j].as_str() {
            "--pid" => {
                j += 1;
                pid = Some(parse_u32(
                    args.get(j).ok_or("--pid needs a value")?,
                    "--pid",
                )?);
            }
            "--nonce" => {
                j += 1;
                nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
            }
            "--timeout-ms" => {
                j += 1;
                timeout_ms = parse_u64(
                    args.get(j).ok_or("--timeout-ms needs a value")?,
                    "--timeout-ms",
                )?;
            }
            other => return Err(format!("ax-observe: unknown arg '{other}'")),
        }
        j += 1;
    }
    Ok((
        pid.ok_or("ax-observe needs --pid")?,
        nonce.ok_or("ax-observe needs --nonce (owned session only)")?,
        timeout_ms,
    ))
}

fn parse_owned_wid(args: &[String], cmd: &str) -> Result<(u32, String, u32), String> {
    let mut pid: Option<u32> = None;
    let mut nonce: Option<String> = None;
    let mut wid: Option<u32> = None;
    let mut j = 0;
    while j < args.len() {
        match args[j].as_str() {
            "--pid" => {
                j += 1;
                pid = Some(parse_u32(
                    args.get(j).ok_or("--pid needs a value")?,
                    "--pid",
                )?);
            }
            "--nonce" => {
                j += 1;
                nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
            }
            "--wid" => {
                j += 1;
                wid = Some(parse_u32(
                    args.get(j).ok_or("--wid needs a value")?,
                    "--wid",
                )?);
            }
            other => return Err(format!("{cmd}: unknown arg '{other}'")),
        }
        j += 1;
    }
    Ok((
        pid.ok_or(format!("{cmd} needs --pid"))?,
        nonce.ok_or(format!("{cmd} needs --nonce"))?,
        wid.ok_or(format!("{cmd} needs --wid"))?,
    ))
}

/// Shared identity parser for the signed-fixture commands: the serve
/// announcement (socket/pid/nonce source), the presented nonce claim, the
/// expected designated requirement (from `fixture-verify` output), the
/// selected fixture caller id, and the exact target window id. Presence
/// only; shapes and the claim-vs-announcement equality gate live in the
/// fixture-post boundary (exit 2 there, never a post).
fn parse_fixture_target(
    args: &[String],
    cmd: &str,
) -> Result<(String, String, String, String, u32), String> {
    let mut announcement: Option<String> = None;
    let mut nonce: Option<String> = None;
    let mut signer: Option<String> = None;
    let mut caller: Option<String> = None;
    let mut wid: Option<u32> = None;
    let mut j = 0;
    while j < args.len() {
        match args[j].as_str() {
            "--announcement" => {
                j += 1;
                announcement = Some(args.get(j).ok_or("--announcement needs a value")?.clone());
            }
            "--nonce" => {
                j += 1;
                nonce = Some(args.get(j).ok_or("--nonce needs a value")?.clone());
            }
            "--signer" => {
                j += 1;
                signer = Some(args.get(j).ok_or("--signer needs a value")?.clone());
            }
            "--caller" => {
                j += 1;
                caller = Some(args.get(j).ok_or("--caller needs a value")?.clone());
            }
            "--wid" => {
                j += 1;
                wid = Some(parse_u32(
                    args.get(j).ok_or("--wid needs a value")?,
                    "--wid",
                )?);
            }
            "--chord" => {
                // Consumed by the posting command's own chord leg below;
                // skipped here so the shared identity parser accepts the
                // full `fixture-post` argv without claiming the value.
                j += 1;
                args.get(j).ok_or("--chord needs a value")?;
            }
            other => return Err(format!("{cmd}: unknown arg '{other}'")),
        }
        j += 1;
    }
    Ok((
        announcement.ok_or(format!("{cmd} needs --announcement"))?,
        nonce.ok_or(format!("{cmd} needs --nonce"))?,
        signer.ok_or(format!("{cmd} needs --signer"))?,
        caller.ok_or(format!("{cmd} needs --caller"))?,
        wid.ok_or(format!("{cmd} needs --wid"))?,
    ))
}
