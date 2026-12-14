#![forbid(unsafe_code)]

//! Development-only fixture leg runner: the complete real driver entry
//! point from baseline through owned shutdown.
//!
//! `fixture-leg` owns the whole lifecycle in one controller: capture the
//! full baseline before ANY setup effect, launch the signed fixture bundle
//! through LaunchServices into a private run directory, bind its
//! announcement (socket, PID, nonce) plus executable/launch-date/code
//! signature, spawn the fixture-scoped product as an exact held `Child`,
//! prove the return route on a newly created owned Space, drive the
//! requested semantic chords through the admitted driver, then tear down in
//! order (exact product stop first, starting-Space restore, owned window
//! closes, identity-verified fixture shutdown and reap, owned empty-Space
//! removal, awake stop, final capture and compare).
//!
//! Fixture-only scope is fixed: exactly `io.github.omnitiler.live-fixture`,
//! never another scope, never unscoped. The single-shot external
//! `fixture-post`/`fixture-focus` commands (no controller lifecycle, no
//! registry) refuse rather than pretend a clean leg; the usable repeated
//! driver path lives here.

use crate::config::ProbeModifier;
use crate::fixture_burst::BurstKind;
#[cfg(target_os = "macos")]
use crate::fixture_owned_space::{
    OneSendPin, PlacementWait, PostOnlyOwnedSpace, WindowMembership, await_joined_on_owned_space,
    establish_post_only_owned_space, pin_one_send, plan_owned_destinations,
    post_only_placement_refusal,
};
use crate::input_policy::InputPreset;
#[cfg(target_os = "macos")]
use crate::live_leg::{AdmissionScope, FixtureRecord, ProductRecord, required_scope};
use crate::live_leg::{LiveLeg, LiveLegTransport};
#[cfg(target_os = "macos")]
use crate::space_probe::NativeSpaces;

/// Exact fixture bundle scope for fixture-only legs. No other app scope.
pub const FIXTURE_SCOPE: &str = "io.github.omnitiler.live-fixture";

/// Fixture bundle leaf under the repository target directory (dev-only
/// build layout, assembled by the fixture-bundle recipe). Descriptive only:
/// resolution is executable-anchored (see [`FIXTURE_BUNDLE_FILE_NAME`]) and
/// never joins the process working directory.
pub const FIXTURE_BUNDLE_LEAF: &str = "target/macos/OmniTilerLiveFixture.app";

/// Fixture bundle file name: the sibling of the probe bundle under the same
/// parent directory (dev-only build layout, assembled by the fixture-bundle
/// recipe). The controller resolves it next to its own signed bundle root,
/// so a LaunchServices launch (whose working directory is not the
/// repository) finds the same signed layout.
pub const FIXTURE_BUNDLE_FILE_NAME: &str = "OmniTilerLiveFixture.app";

/// Owned-bundle marker inside the fixture bundle (same shape as the
/// fixture-bundle recipe's fixed-bundle guard).
pub const FIXTURE_MARKER_REL: &str = "Contents/Resources/.omnitiler-fixture-marker";

/// Bundle executable inside the fixture bundle.
pub const FIXTURE_EXE_REL: &str = "Contents/MacOS/tiler-live-fixture";

/// Environment override for the fixture bundle path (development only).
/// The bind still enforces the exact bundle scope plus the code signature,
/// so an override can never widen the leg's authority.
pub const FIXTURE_APP_ENV: &str = "OMNITILER_FIXTURE_APP";

/// Bounded wait for the LaunchServices announcement file in seconds
/// (genuine deadline: `open(1)` offers no readiness event; stated here).
pub const ANNOUNCE_WAIT_SECS: u64 = 15;

/// Bounded wait for the LaunchServices product `tilestarted` line in
/// seconds (genuine deadline: `open(1)` offers no readiness event and the
/// product owns its startup latency; stated here).
pub const PRODUCT_WAIT_SECS: u64 = 30;

/// Leg bounds in seconds: 60..=MAX_TILE_SECONDS (reused, never a hardcoded
/// mismatch: the leg seconds ride verbatim into the product `--seconds`
/// flag, so the leg max is exactly what the product accepts).
pub const LEG_MIN_SECONDS: u64 = 60;
/// Leg bounds in seconds: 60..=MAX_TILE_SECONDS (reused, never a hardcoded
/// mismatch: the leg seconds ride verbatim into the product `--seconds`
/// flag, so the leg max is exactly what the product accepts).
pub const LEG_MAX_SECONDS: u64 = crate::tile::MAX_TILE_SECONDS;

/// Maximum chords per leg invocation (bounded automation, never open-ended).
pub const LEG_MAX_CHORDS: usize = 32;

/// Diagnostic-only chord: one owned window receives two real `maximize-m`
/// posts through the product tap, with native AX/CG frames captured before,
/// between and after. The first press must move the frame; the second must
/// restore the exact base. This is native behaviour evidence, not slice-5
/// acceptance and not a product command.
pub const MAXIMIZE_TOGGLE_CHORD: &str = "maximize-toggle";

/// Diagnostic first float and re-float on the same owned window.
pub const FLOAT_PLACEMENT_CHORD: &str = "float-placement";

/// Diagnostic-only alias for a pager rebuild across an owned-Space round trip.
pub(crate) const PAGER_SWITCH_CHORD: &str = "pager-switch";

/// Paired main/non-main detached fullscreen regression, with trailing reuse.
pub(crate) const DETACHED_FULLSCREEN_CHORD: &str = "detached-fullscreen";
/// Main-display fullscreen directional focus with no vertical neighbor.
pub(crate) const DETACHED_FOCUS_STAY_CHORD: &str = "detached-focus-stay";
/// Born-fullscreen detached slot on one display: the owned member is
/// native fullscreen before the product starts, and Redundant/Away/Return
/// run on the operator's own prompted physical clicks (the fixture
/// never synthesizes pointer input). Needs --seconds at the product
/// maximum so the three click waits fit the product lifetime.
pub(crate) const DETACHED_BORN_FULLSCREEN_CHORD: &str = "detached-born-fullscreen";

/// The variant payloads are consumed by the macOS launch arms; the portable
/// parser tests build every variant without reading the socket payload, so
/// the non-macOS lib build gets a scoped allowance instead of cfg-ing fields
/// out of portable variants.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum BurstMode {
    Socket {
        windows: usize,
        main_only: bool,
    },
    Chords {
        kind: BurstKind,
        windows: usize,
        actions: usize,
    },
}

pub(crate) fn burst_mode(chord: &str) -> Option<BurstMode> {
    use crate::fixture_burst::{
        BURST_ACTIONS, BURST_MAX_ACTIONS, BURST_MAX_WINDOWS, BURST_WINDOWS, FOCUS_BURST_CHORD,
        FRAME_BURST_CHORD,
    };
    match chord {
        "socket-burst" => Some(BurstMode::Socket {
            windows: BURST_WINDOWS,
            main_only: false,
        }),
        // Explicit fallback arm: the default window count on the single
        // main-owned Desktop, with the non-main current fenced unchanged.
        // There is deliberately no wide alias for it.
        "socket-burst-main" => Some(BurstMode::Socket {
            windows: BURST_WINDOWS,
            main_only: true,
        }),
        "socket-burst-wide" => Some(BurstMode::Socket {
            windows: BURST_MAX_WINDOWS,
            main_only: false,
        }),
        FRAME_BURST_CHORD => Some(BurstMode::Chords {
            kind: BurstKind::Move,
            windows: BURST_WINDOWS,
            actions: BURST_ACTIONS,
        }),
        FOCUS_BURST_CHORD => Some(BurstMode::Chords {
            kind: BurstKind::Focus,
            windows: BURST_WINDOWS,
            actions: BURST_ACTIONS,
        }),
        "frame-burst-wide" => Some(BurstMode::Chords {
            kind: BurstKind::Move,
            windows: BURST_MAX_WINDOWS,
            actions: BURST_MAX_ACTIONS,
        }),
        _ => None,
    }
}

pub(crate) fn validate_burst_options(
    chords: &[String],
    incompatible_probe: bool,
) -> Result<(), String> {
    // Burst and rapid arms share this alone/incompatible-probe shape: one
    // controller chord, no hover probe, corrupt store, or cursor-follow
    // override muddying the measured sequence evidence.
    let chord = chords
        .iter()
        .find(|chord| burst_mode(chord).is_some())
        .or_else(|| {
            chords
                .iter()
                .find(|chord| crate::fixture_rapid::RapidKind::from_chord(chord).is_some())
        });
    let Some(chord) = chord else {
        return Ok(());
    };
    if chords.len() != 1 {
        return Err(format!("{chord} must be the only --chord"));
    }
    if incompatible_probe {
        return Err(format!(
            "{chord} refuses --hover-probe, --corrupt-intent-store and --focus-follows-cursor"
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DetachedDisplayRole {
    Main,
    NonMain,
}

impl DetachedDisplayRole {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::NonMain => "non-main",
        }
    }
}

/// Diagnostic-only arm for explicit-Apply verification: one Compatible
/// send-follow against a controller-owned source and a distinct
/// controller-owned target, expected to refuse at native Desktop-N holder
/// resolution without posting. Runs alone; the controller derives the
/// `send-N` chord from the freshly observed target ordinal (never a
/// hardcoded user ordinal) and performs no settings writes.
pub const APPLY_SEND_CHORD: &str = "apply-send";

/// D2 qualification-only arm: sampled CompositeReadback would-post
/// verdicts around controller-owned appends, with no product launch and
/// zero posts (see `fixture_composite`). Runs alone under Compatible.
pub(crate) const COMPOSITE_READBACK_CHORD: &str = "composite-readback";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompositeKind {
    Normal,
    Reopen,
    UnrelatedClose,
    UnexpectedRow,
}

/// One composite-readback qualification leg: the trial kind plus its
/// pinned display target. The default target is the CG main display;
/// only the exact `-secondary` normal and `-reopen-secondary` chords
/// pin the unique non-main display instead, and an explicit secondary
/// target never falls back to main when it cannot be pinned. Any
/// other secondary spelling is an unknown chord.
/// The fields are consumed by the macOS composite arm; the non-macOS
/// lib build gets the same scoped allowance as [`BurstMode`].
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CompositeLeg {
    pub(crate) kind: CompositeKind,
    pub(crate) secondary: bool,
}

impl CompositeLeg {
    pub(crate) fn from_chord(chord: &str) -> Option<Self> {
        let (kind, secondary) = match chord {
            COMPOSITE_READBACK_CHORD => (CompositeKind::Normal, false),
            "composite-readback-reopen" => (CompositeKind::Reopen, false),
            "composite-readback-unrelated-close" => (CompositeKind::UnrelatedClose, false),
            "composite-readback-unexpected-row" => (CompositeKind::UnexpectedRow, false),
            "composite-readback-secondary" => (CompositeKind::Normal, true),
            "composite-readback-reopen-secondary" => (CompositeKind::Reopen, true),
            _ => return None,
        };
        Some(Self { kind, secondary })
    }
}

/// Operator settle window (harness only): milliseconds the leg holds before
/// its first chord and again after its last chord, so an operator can drive
/// extra owned fixture windows over the announced control socket and read
/// native frames while the product is running. Absent or `0` leaves the
/// leg's own timing untouched. Never a product flag: this only spaces the
/// harness's chord posts.
pub const SETTLE_ENV: &str = "OMNITILER_FIXTURE_LEG_SETTLE_MS";

/// Upper bound for one operator settle window (milliseconds).
pub const SETTLE_MAX_MS: u64 = 20_000;

/// Shutdown margin required on top of both settle windows, so the product's
/// own bounded lifetime never expires mid-hold.
pub const SETTLE_LIFETIME_MARGIN_MS: u64 = 10_000;

/// One fixture-leg invocation.
pub struct FixtureLegOpts {
    pub seconds: u64,
    pub chords: Vec<String>,
    pub preset: InputPreset,
    pub modifier: ProbeModifier,
    /// Expected fixture designated requirement (from the fixture-bundle
    /// verification output at preflight; machine-specific, never hardcoded
    /// here). Must be the complete single `designated => …` line.
    pub signer: String,
    /// Forward the tile command's CLI-only focus-follows-cursor override.
    pub focus_follows_cursor: bool,
    /// Run the opt-in bounded native hover proof after the chords
    /// (`fixture_hover::run`). Requires at least
    /// [`crate::fixture_hover::HOVER_MIN_WINDOWS`] chords and launches the
    /// product with stage-timing diagnostics; default off.
    pub hover_probe: bool,
    /// Diagnostic-only: pre-seed the isolated intent store with malformed
    /// JSON before the product launches. The product must fail closed to an
    /// empty store and keep operating; never a product setting.
    pub corrupt_intent_store: bool,
}

/// Own signed bundle root for a controller executable running from the
/// assembled bundle layout (`<name>.app/Contents/MacOS/<bin>`). Pure;
/// unit-tested. Returns `None` for any other layout (developer `cargo run`,
/// test binaries): callers fail closed rather than guessing from the working
/// directory (which LaunchServices does not set to the repository).
fn own_bundle_root(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let root = contents.parent()?;
    if macos.file_name()? != std::ffi::OsStr::new("MacOS") {
        return None;
    }
    if contents.file_name()? != std::ffi::OsStr::new("Contents") {
        return None;
    }
    if root.extension()? != std::ffi::OsStr::new("app") {
        return None;
    }
    Some(root.to_path_buf())
}

/// Verify the fixed fixture artifact before any launch: the owned marker
/// names exactly the fixture scope and the executable exists without
/// symlinks. Mirrors the fixture-bundle recipe's fixed-bundle guard; refuses
/// foreign bundles before any effect.
fn verify_fixture_artifact(bundle: &std::path::Path) -> Result<(), String> {
    let marker = bundle.join(FIXTURE_MARKER_REL);
    match std::fs::symlink_metadata(&marker) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err("fixture-leg: fixture marker is a symlink; refusing".to_owned());
        }
        Ok(meta) if meta.is_file() => {}
        _ => {
            return Err(
                "fixture-leg: fixture bundle lacks the owned marker; refusing foreign bundle"
                    .to_owned(),
            );
        }
    }
    let raw = std::fs::read_to_string(&marker)
        .map_err(|_| "fixture-leg: fixture marker unreadable; refusing".to_owned())?;
    if raw.lines().next().unwrap_or("") != FIXTURE_SCOPE {
        return Err("fixture-leg: fixture marker mismatch; refusing foreign bundle".to_owned());
    }
    let exe = bundle.join(FIXTURE_EXE_REL);
    match std::fs::symlink_metadata(&exe) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err("fixture-leg: fixture executable is a symlink; refusing".to_owned())
        }
        Ok(meta) if meta.is_file() => Ok(()),
        _ => Err("fixture-leg: fixture executable missing; refusing".to_owned()),
    }
}

/// Check one fixture bundle directory: never a symlink, always a directory
/// carrying the owned marker plus executable (see
/// [`verify_fixture_artifact`]). Shared by the override and the
/// executable-anchored default, so an override can never widen the leg's
/// authority.
fn check_fixture_bundle(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(
            "fixture-leg: fixture bundle path is a symlink; refusing".to_owned(),
        ),
        Ok(meta) if meta.is_dir() => verify_fixture_artifact(path).map(|()| path.to_path_buf()),
        Ok(_) => Err("fixture-leg: fixture bundle path is not a directory; refusing".to_owned()),
        Err(_) => Err(
            "fixture-leg: fixture bundle missing (build it first with the fixture-bundle recipe); refusing"
                .to_owned(),
        ),
    }
}

/// Resolve the fixture bundle directory: the environment override when set,
/// else the sibling of the controller's own signed bundle root. The working
/// directory is never consulted: under LaunchServices it is not the
/// repository. The path must be an existing non-symlink directory carrying
/// the fixture marker; the exact scope plus signature bind happens later and
/// refuses anything but the signed fixture bundle. Pure in `exe` plus the
/// override (see [`fixture_bundle_path`]); unit-tested.
fn resolve_fixture_bundle(
    exe: &std::path::Path,
    override_path: Option<&str>,
) -> Result<std::path::PathBuf, String> {
    if let Some(path) = override_path.filter(|path| !path.is_empty()) {
        return check_fixture_bundle(std::path::Path::new(path));
    }
    let root = own_bundle_root(exe).ok_or_else(|| {
        "fixture-leg: controller is not running from the signed bundle layout (launch through the signed probe bundle or set OMNITILER_FIXTURE_APP); refusing"
            .to_owned()
    })?;
    let parent = root.parent().ok_or_else(|| {
        "fixture-leg: signed bundle root has no parent directory; refusing".to_owned()
    })?;
    check_fixture_bundle(&parent.join(FIXTURE_BUNDLE_FILE_NAME))
}

/// Resolve the fixture bundle directory: the environment override when set,
/// else the sibling of the controller's own signed bundle root (see
/// [`resolve_fixture_bundle`]).
#[cfg(target_os = "macos")]
pub(crate) fn fixture_bundle_path() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("fixture-leg: executable path unreadable ({e})"))?;
    let override_path = std::env::var(FIXTURE_APP_ENV).ok();
    resolve_fixture_bundle(&exe, override_path.as_deref())
}

/// Fixed signed product bundle leaf under the repository target directory
/// (dev-only build layout, assembled by the probe-bundle recipe).
/// Descriptive only: resolution is executable-anchored (see
/// [`PRODUCT_BUNDLE_FILE_NAME`]) and never joins the process working
/// directory.
pub const PRODUCT_BUNDLE_LEAF: &str = "target/macos/OmniTilerProbe.app";

/// Product bundle file name: the controller's own signed bundle root when it
/// runs from the assembled layout (see [`own_bundle_root`).
pub const PRODUCT_BUNDLE_FILE_NAME: &str = "OmniTilerProbe.app";

/// Owned-bundle marker inside the product bundle (same shape as the
/// launch script's fixed-bundle guard).
pub const PRODUCT_MARKER_REL: &str = "Contents/Resources/.omnitiler-probe-marker";

/// Bundle executable inside the product bundle.
pub const PRODUCT_EXE_REL: &str = "Contents/MacOS/tiler-macos";

/// Environment override for the product bundle path (development only).
/// The bind still enforces the exact probe bundle scope plus the marker,
/// so an override can never widen the leg's authority.
pub const PRODUCT_APP_ENV: &str = "OMNITILER_PROBE_APP";

/// Isolated intent-store leaf under the controller-owned product directory.
/// The product receives `OMNITILER_INTENT_STORE_DIR` pointing here; both
/// guarded two-launch product instances share this one store, and owned
/// teardown removes exactly this directory (never the per-user store).
pub(crate) const ISOLATED_STORE_LEAF: &str = "intent-store";

/// Check one product bundle directory: never a symlink, always a directory
/// carrying the owned marker plus executable (see
/// [`verify_product_artifact`]). Shared by the override and the
/// executable-anchored default, so an override can never widen the leg's
/// authority.
#[cfg(any(target_os = "macos", test))]
fn check_product_bundle(path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(
            "fixture-leg: product bundle path is a symlink; refusing".to_owned(),
        ),
        Ok(meta) if meta.is_dir() => verify_product_artifact(path).map(|()| path.to_path_buf()),
        Ok(_) => {
            Err("fixture-leg: product bundle path is not a directory; refusing".to_owned())
        }
        Err(_) => Err(
            "fixture-leg: product bundle missing (build it first with the probe-bundle recipe); refusing"
                .to_owned(),
        ),
    }
}

/// Resolve the product bundle directory: the environment override when set,
/// else the controller's own signed bundle root. The working directory is
/// never consulted: under LaunchServices it is not the repository. The
/// controller itself runs from the probe bundle, so the own root is the
/// product bundle; the owned-marker check refuses any foreign host bundle
/// before any effect. Pure in `exe` plus the override (see
/// [`product_bundle_path`]); unit-tested.
#[cfg(any(target_os = "macos", test))]
fn resolve_product_bundle(
    exe: &std::path::Path,
    override_path: Option<&str>,
) -> Result<std::path::PathBuf, String> {
    if let Some(path) = override_path.filter(|path| !path.is_empty()) {
        return check_product_bundle(std::path::Path::new(path));
    }
    let root = own_bundle_root(exe).ok_or_else(|| {
        "fixture-leg: controller is not running from the signed bundle layout (launch through the signed probe bundle or set OMNITILER_PROBE_APP); refusing"
            .to_owned()
    })?;
    check_product_bundle(&root)
}

/// Resolve the product bundle directory: the environment override when set,
/// else the controller's own signed bundle root (see
/// [`resolve_product_bundle`]). The leg launches the product through
/// LaunchServices from this bundle (never a direct executable spawn, which
/// would lose the signed attribution).
#[cfg(target_os = "macos")]
pub(crate) fn product_bundle_path() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("fixture-leg: executable path unreadable ({e})"))?;
    let override_path = std::env::var(PRODUCT_APP_ENV).ok();
    resolve_product_bundle(&exe, override_path.as_deref())
}

/// Resolve the fixture bundle and prove its executable's designated
/// requirement before the leg begins. Every arm later binds the same signer.
fn preflight_fixture_bundle(
    exe: &std::path::Path,
    fixture_override: Option<&str>,
    signer: &str,
    designated_tail: impl FnOnce(&str) -> Result<String, String>,
) -> Result<std::path::PathBuf, (i32, String)> {
    let fixture = resolve_fixture_bundle(exe, fixture_override).map_err(|e| (2, e))?;
    let fixture_exe = fixture.join(FIXTURE_EXE_REL);
    let fixture_exe = fixture_exe.to_str().ok_or_else(|| {
        (
            2,
            "fixture-leg: fixture executable path is not UTF-8".to_owned(),
        )
    })?;
    let actual = designated_tail(fixture_exe).map_err(|e| (2, e))?;
    if actual != signer {
        return Err((
            2,
            "fixture-leg: fixture designated requirement mismatch; refusing before setup"
                .to_owned(),
        ));
    }
    Ok(fixture)
}

/// Verify the fixed product artifact before any launch: the owned marker
/// names exactly the probe bundle ID and the executable exists without
/// symlinks. Mirrors the launch script's fixed-bundle guard; refuses
/// foreign bundles before any effect.
#[cfg(any(target_os = "macos", test))]
fn verify_product_artifact(bundle: &std::path::Path) -> Result<(), String> {
    let marker = bundle.join(PRODUCT_MARKER_REL);
    match std::fs::symlink_metadata(&marker) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err("fixture-leg: product marker is a symlink; refusing".to_owned());
        }
        Ok(meta) if meta.is_file() => {}
        _ => {
            return Err(
                "fixture-leg: product bundle lacks the owned marker; refusing foreign bundle"
                    .to_owned(),
            );
        }
    }
    let raw = std::fs::read_to_string(&marker)
        .map_err(|_| "fixture-leg: product marker unreadable; refusing".to_owned())?;
    if raw.lines().next().unwrap_or("") != crate::BUNDLE_ID {
        return Err("fixture-leg: product marker mismatch; refusing foreign bundle".to_owned());
    }
    let exe = bundle.join(PRODUCT_EXE_REL);
    match std::fs::symlink_metadata(&exe) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err("fixture-leg: product executable is a symlink; refusing".to_owned())
        }
        Ok(meta) if meta.is_file() => Ok(()),
        _ => Err("fixture-leg: product executable missing; refusing".to_owned()),
    }
}

/// Create an owned private run directory: fresh unique leaf, mode 0700,
/// never a symlink, owned by the current UID. Refuses on any deviation.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn create_owned_run_dir(tag: &str) -> Result<std::path::PathBuf, String> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("fixture-leg-{tag}-{}-{id}", std::process::id()));
    match std::fs::symlink_metadata(&dir) {
        Ok(_) => {
            return Err("fixture-leg: run directory already exists; refusing".to_owned());
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("fixture-leg: run directory metadata refused ({e})")),
    }
    std::fs::create_dir(&dir).map_err(|e| format!("fixture-leg: run directory refused ({e})"))?;
    crate::desktop_shortcuts::ensure_private_dir(&dir)?;
    Ok(dir)
}

/// Parse and bound one operator settle window from its raw environment
/// value. Pure; unit-tested. `None`, empty, or `0` means no settle. The
/// window must leave the product's own bounded lifetime intact (both holds
/// plus one shutdown margin), so a settle can never outlive the run it is
/// observing.
fn settle_ms_from(raw: Option<&str>, seconds: u64) -> Result<u64, String> {
    let Some(raw) = raw else { return Ok(0) };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(0);
    }
    let value: u64 = raw.parse().map_err(|_| {
        format!("fixture-leg: {SETTLE_ENV} must be whole milliseconds (got '{raw}')")
    })?;
    if value == 0 {
        return Ok(0);
    }
    if value > SETTLE_MAX_MS {
        return Err(format!(
            "fixture-leg: {SETTLE_ENV} {value}ms exceeds the {SETTLE_MAX_MS}ms settle bound; refusing"
        ));
    }
    if value
        .saturating_mul(2)
        .saturating_add(SETTLE_LIFETIME_MARGIN_MS)
        > seconds.saturating_mul(1000)
    {
        return Err(format!(
            "fixture-leg: {SETTLE_ENV} {value}ms twice plus a {SETTLE_LIFETIME_MARGIN_MS}ms margin does not fit the {seconds}s product lifetime; refusing"
        ));
    }
    Ok(value)
}

/// Read the operator settle window from the environment (harness only).
fn settle_ms(seconds: u64) -> Result<u64, String> {
    settle_ms_from(std::env::var(SETTLE_ENV).ok().as_deref(), seconds)
}

/// Hold for one settle window, polling the interrupt latch so SIGINT/SIGTERM
/// still unwinds through the leg's full teardown.
#[cfg(target_os = "macos")]
pub(crate) fn settle_hold(ms: u64) -> Result<(), (i32, String)> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < deadline {
        if crate::space_drag_diag_live::diag_interrupted() {
            return Err((
                1,
                "fixture-leg: interrupted (SIGINT/SIGTERM latched); restoring".to_owned(),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(())
}

/// Fixture `serve` argv for one LaunchServices launch: the run directory
/// always, and `--all-desktops` only for the rapid arms (their single
/// fixture window must stay foreground-eligible on every staged owned
/// Desktop while the product switches between them). Ordinary launches
/// are byte-identical to the historical `serve --dir <run>` shape. Pure;
/// unit-tested.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn fixture_serve_args(run_dir: &std::path::Path, all_desktops: bool) -> Vec<String> {
    let mut args = vec!["serve".to_owned()];
    if all_desktops {
        args.push("--all-desktops".to_owned());
    }
    args.push("--dir".to_owned());
    args.push(run_dir.to_string_lossy().into_owned());
    args
}

/// Launch the signed fixture bundle through LaunchServices into the owned
/// run directory. Returns when `open(1)` spawns (LaunchServices owns the
/// process from here; no `Child` is held, so lifetime rides the bound
/// executable/launch-date plus the run nonce). Only rapid arms pass
/// `all_desktops` (see [`fixture_serve_args`]); every other caller keeps
/// the ordinary launch unchanged, and the exact executable/socket/nonce
/// ownership bind after launch is identical either way.
#[cfg(target_os = "macos")]
pub(crate) fn launch_fixture_bundle(
    bundle: &std::path::Path,
    run_dir: &std::path::Path,
    all_desktops: bool,
) -> Result<(), String> {
    let announcement = run_dir.join("announcement.json");
    let stderr_log = run_dir.join("stderr.log");
    let status = std::process::Command::new("open")
        .args([
            "-n",
            "--stdout",
            &announcement.to_string_lossy(),
            "--stderr",
            &stderr_log.to_string_lossy(),
        ])
        .arg(bundle)
        .arg("--args")
        .args(fixture_serve_args(run_dir, all_desktops))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("fixture-leg: fixture launch spawn refused ({e})"))?;
    if !status.success() {
        return Err(format!(
            "fixture-leg: fixture launch spawn refused (open exit {})",
            status.code().unwrap_or(-1)
        ));
    }
    Ok(())
}

/// Read the single announcement line with a genuine deadline (`open(1)`
/// offers no readiness event; stated here where the timer is defined). A
/// latched SIGINT/SIGTERM aborts the wait so the leg's teardown still runs.
#[cfg(target_os = "macos")]
pub(crate) fn read_announcement(run_dir: &std::path::Path) -> Result<String, String> {
    let path = run_dir.join("announcement.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(ANNOUNCE_WAIT_SECS);
    loop {
        match std::fs::read_to_string(&path) {
            Ok(raw) => {
                for line in raw.lines() {
                    let line = line.trim();
                    if !line.is_empty() {
                        return Ok(line.to_owned());
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("fixture-leg: announcement file refused ({e})")),
        }
        if crate::space_drag_diag_live::diag_interrupted() {
            return Err(
                "fixture-leg: interrupted (SIGINT/SIGTERM latched) while waiting for the announcement; restoring"
                    .to_owned(),
            );
        }
        if std::time::Instant::now() >= deadline {
            return Err(
                "fixture-leg: announcement unreadable past the launch deadline; refusing"
                    .to_owned(),
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Build the exact product argv for a LaunchServices launch: the fixed
/// fixture-only scope, the leg seconds verbatim (always within
/// [`LEG_MIN_SECONDS`]..=[`LEG_MAX_SECONDS`], hence product-accepted), the
/// tap route, the leg preset, the exact-run directory, plus the
/// controller-owned gate SIDs (repeatable `--fixture-owned-space`) and the
/// recorded starting current. Pure: the launch-args test pins the fixed
/// scope plus private gate IDs (never `--unscoped`, never another scope).
/// Shared by the single-launch `fixture-leg` and both launches of
/// `fixture-restart`, so the product flag surface has exactly one source.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn product_argv(
    seconds: u64,
    preset: InputPreset,
    modifier: ProbeModifier,
    focus_follows_cursor: bool,
    product_dir: &std::path::Path,
    owned_sids: &[u64],
    starting_sid: Option<u64>,
) -> Vec<String> {
    let mut argv = vec![
        "tile".to_owned(),
        "--user-start".to_owned(),
        "--scope".to_owned(),
        FIXTURE_SCOPE.to_owned(),
        "--seconds".to_owned(),
        seconds.to_string(),
        "--input".to_owned(),
        "tap".to_owned(),
        "--preset".to_owned(),
        preset.as_str().to_owned(),
        "--run-dir".to_owned(),
        product_dir.to_string_lossy().into_owned(),
    ];
    if focus_follows_cursor {
        argv.push("--focus-follows-cursor".to_owned());
    }
    for sid in owned_sids {
        argv.push("--fixture-owned-space".to_owned());
        argv.push(sid.to_string());
    }
    if let Some(starting) = starting_sid {
        argv.push("--fixture-starting-space".to_owned());
        argv.push(starting.to_string());
    }
    argv.insert(0, format!("--ctrl={}", modifier.as_str()));
    argv
}

fn validate_rapid_product_config(
    preset: InputPreset,
    modifier: ProbeModifier,
) -> Result<(), String> {
    crate::runtime_types::RuntimeConfig {
        modifier,
        allowed_bundles: vec![FIXTURE_SCOPE.to_owned()],
        tile_bindings: Some(crate::input_policy::effective_bindings(
            preset,
            modifier,
            &crate::tile::product_catalogue(),
        )),
        ..crate::runtime_types::RuntimeConfig::default()
    }
    .validate()
}

/// Read the product `tilestarted` announcement (PID plus run ID) from the
/// LaunchServices stdout log: the first `tilestarted:true` JSON line.
/// `None` while unwritten or unparsable (the caller polls under its own
/// genuine deadline). Pure file shape; unit-tested.
#[cfg(target_os = "macos")]
fn read_product_started(stdout_log: &std::path::Path) -> Option<(u32, String)> {
    let raw = std::fs::read_to_string(stdout_log).ok()?;
    raw.lines().find_map(|line| {
        let value = serde_json::from_str::<serde_json::Value>(line.trim()).ok()?;
        if value.get("tilestarted") != Some(&serde_json::Value::Bool(true)) {
            return None;
        }
        let pid = value
            .get("pid")
            .and_then(serde_json::Value::as_u64)
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 1)?;
        let announced = value
            .get("runid")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)?;
        Some((pid, announced))
    })
}

/// Before `tilestarted` the product has no PID announcement. Correlate its
/// atomically published refusal with the private directory's nonce, and
/// require an empty announcement stream. A file from any other run (or
/// unreadable evidence) cannot clear a pending launch.
#[cfg(any(target_os = "macos", test))]
fn read_product_startup_refusal(
    product_dir: &std::path::Path,
    run_id: &str,
) -> Option<serde_json::Value> {
    let outcome_path = product_dir.join("outcome.json");
    if run_id.is_empty()
        || !std::fs::symlink_metadata(&outcome_path).ok()?.is_file()
        || std::fs::read_to_string(product_dir.join("run-id"))
            .ok()?
            .trim()
            != run_id
        || !std::fs::read_to_string(product_dir.join("stdout.log"))
            .ok()?
            .is_empty()
    {
        return None;
    }
    let outcome: serde_json::Value =
        serde_json::from_slice(&std::fs::read(outcome_path).ok()?).ok()?;
    (outcome["outcome"] == "refused"
        && outcome["reason"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
        && outcome
            .get("runid")
            .is_none_or(|id| id.as_str() == Some(run_id)))
    .then_some(outcome)
}

/// Launch the signed product bundle through LaunchServices with the exact
/// `tile` argv, then bind the `tilestarted` announcement (PID plus run ID)
/// plus the running bundle/executable/launch identity. `open(1)` owns no
/// product lifetime (no `Child` is held: the wrapper exit is never native
/// success), so the returned record binds the LaunchServices lifetime for
/// the leg's identity-verified stop. Never a direct executable spawn (which
/// would lose the signed TCC attribution), never a PID/name guess: the PID
/// is fresh (absent before launch), the run ID equals this run's, and the
/// bundle/executable/launch-date join is live. A latched SIGINT/SIGTERM
/// aborts the announcement wait; the caller resolves pending absence and
/// teardown keeps any unproven launch as residue without signals.
#[cfg(target_os = "macos")]
pub(crate) fn launch_product_ls(
    leg: &mut LiveLeg<LiveLegTransport>,
    bundle: &std::path::Path,
    product_dir: &std::path::Path,
    store_dir: &std::path::Path,
    argv: &[String],
    run_id: &str,
    stage_diagnostics: bool,
) -> Result<ProductRecord, String> {
    use std::collections::BTreeSet;
    // A previous terminal artifact must never testify for a fresh launch.
    if !matches!(
        std::fs::symlink_metadata(product_dir.join("outcome.json")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    ) {
        return Err("fixture-leg: product launch directory already has terminal evidence".into());
    }
    // PIDs of this bundle before launch: the announced PID must be fresh.
    let before: BTreeSet<i32> = crate::ffi::running_apps()
        .into_iter()
        .filter_map(|(pid, bundle_id)| (bundle_id == crate::BUNDLE_ID).then_some(pid))
        .collect();
    let stdout_log = product_dir.join("stdout.log");
    let stderr_log = product_dir.join("stderr.log");
    let mut open = std::process::Command::new("open");
    open.arg("-n")
        .arg("-o")
        .arg(&stdout_log)
        .arg("--stderr")
        .arg(&stderr_log);
    // Opt-in diagnostics (hover probe or the diagnostic-joined stay arm):
    // stage timing plus the cause tokens ride the product's own environment
    // for this launch only (adapter-only, never a settings write). Default
    // runs keep the unchanged environment.
    if stage_diagnostics {
        open.arg("--env")
            .arg(crate::fixture_hover::STAGE_TIMING_ENV);
    }
    // Fixture-scoped durable intent isolation: never read or write the
    // user's real Application Support store during a bounded leg. The
    // product creates the 0700 private directory under this run; the
    // two-launch controller passes the same path to both launches.
    open.arg("--env").arg(format!(
        "{}={}",
        crate::intent_store::STORE_DIR_ENV,
        store_dir.display()
    ));
    let status = open
        .arg(bundle)
        .arg("--args")
        .args(argv)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("fixture-leg: product launch spawn refused ({e})"))?;
    if !status.success() {
        return Err(format!(
            "fixture-leg: product launch spawn refused (open exit {})",
            status.code().unwrap_or(-1)
        ));
    }
    // Bind the run-specific announcement: the first `tilestarted` JSON
    // line (genuine deadline: `open(1)` offers no readiness event and the
    // product owns its startup latency; stated here).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(PRODUCT_WAIT_SECS);
    let (pid, announced_run) = loop {
        if let Some(found) = read_product_started(&stdout_log) {
            break found;
        }
        if let Some(outcome) = read_product_startup_refusal(product_dir, run_id)
            && !crate::ffi::running_apps()
                .into_iter()
                .any(|(pid, bundle)| bundle == crate::BUNDLE_ID && !before.contains(&pid))
        {
            let refusal = serde_json::json!({
                "stage": "product-launch",
                "outcome": "refused",
                "reason": &outcome["reason"],
            });
            leg.note_product_startup_refused(product_dir, outcome)?;
            return Err(refusal.to_string());
        }
        if crate::space_drag_diag_live::diag_interrupted() {
            return Err(
                "fixture-leg: interrupted (SIGINT/SIGTERM latched) while waiting for the product announcement; restoring"
                    .to_owned(),
            );
        }
        if std::time::Instant::now() >= deadline {
            return Err(
                "fixture-leg: product tilestarted unreadable past the launch deadline; refusing"
                    .to_owned(),
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    if announced_run != run_id {
        return Err(
            "fixture-leg: product run ID mismatch (stale or foreign run); refusing".to_owned(),
        );
    }
    if before.contains(&i32::try_from(pid).unwrap_or(0)) {
        return Err(
            "fixture-leg: product PID predates the launch (stale instance, not this run); refusing"
                .to_owned(),
        );
    }
    // Running identity: exact probe bundle scope plus a live executable
    // plus a LaunchServices launch date (direct-binary launches carry no
    // bundle identity and refuse here).
    let identity = crate::fixture_post::fixture_process_identity(pid)
        .map_err(|e| format!("fixture-leg: product identity unreadable ({e})"))?;
    match identity.bundle.as_deref() {
        Some(bundle_id) if bundle_id == crate::BUNDLE_ID => {}
        _ => {
            return Err(
                "fixture-leg: live product bundle is not the signed probe scope; refusing"
                    .to_owned(),
            );
        }
    }
    let (exe, launch) = match (identity.exe, identity.launch) {
        (Some(exe), Some(launch)) if !exe.is_empty() && !launch.is_empty() => (exe, launch),
        _ => {
            return Err(
                "fixture-leg: product executable or launch date unreadable (no LaunchServices lifetime); refusing"
                    .to_owned(),
            );
        }
    };
    // The live executable must be this bundle's executable (exact path or
    // canonical equivalent, never a foreign binary under our bundle ID).
    let expected_exe = bundle.join(PRODUCT_EXE_REL);
    let exe_matches = std::path::Path::new(&exe) == expected_exe.as_path()
        || (std::fs::canonicalize(&exe)
            .is_ok_and(|live| std::fs::canonicalize(&expected_exe).is_ok_and(|want| live == want)));
    if !exe_matches {
        return Err(
            "fixture-leg: product executable is not this bundle's executable; refusing".to_owned(),
        );
    }
    Ok(ProductRecord {
        pid,
        exe,
        launch,
        run_dir: product_dir.to_path_buf(),
        launch_services: true,
    })
}

/// What the leg body returns to the envelope: every chord driver report in
/// order, plus the opt-in hover-probe evidence and the established
/// post-only owned-Space evidence when it ran.
struct LegReports {
    chords: Vec<serde_json::Value>,
    hover_probe: Option<serde_json::Value>,
    owned_space: Option<serde_json::Value>,
    corrupt_store: Option<serde_json::Value>,
}

/// Completed success envelope: the chord reports plus any established
/// owned-Space or corrupt-store evidence. Pure over its inputs;
/// unit-tested.
fn completed_envelope(
    chords: Vec<serde_json::Value>,
    hover_probe: Option<serde_json::Value>,
    owned_space: Option<serde_json::Value>,
    corrupt_store: Option<serde_json::Value>,
    teardown: serde_json::Value,
) -> serde_json::Value {
    let mut envelope = serde_json::json!({
        "outcome": "completed",
        "chords": chords,
        "teardown": teardown,
    });
    if let Some(probe) = hover_probe {
        envelope["hover_probe"] = probe;
    }
    if let Some(owned) = owned_space {
        envelope["owned_space"] = owned;
    }
    if let Some(store) = corrupt_store {
        envelope["corrupt_store"] = store;
    }
    envelope
}

/// Development-only fixture leg runner: the complete real entry point.
/// Exit codes: 2 usage/validation, 1 live-gate/proof/teardown failure with
/// evidence. Every failure path runs the leg teardown (starting-Space
/// restore plus owned cleanup plus final comparison).
pub fn run_fixture_leg(opts: FixtureLegOpts) -> Result<String, (i32, String)> {
    let signer = opts.signer.trim();
    if !signer
        .strip_prefix("designated => ")
        .is_some_and(|body| !body.trim().is_empty() && !body.contains(['\r', '\n']))
    {
        return Err((2, "fixture-leg needs the complete fixture designated requirement, including `designated =>`".to_owned()));
    }
    if opts.seconds < LEG_MIN_SECONDS || opts.seconds > LEG_MAX_SECONDS {
        return Err((
            2,
            format!(
                "fixture-leg needs --seconds {LEG_MIN_SECONDS}..={LEG_MAX_SECONDS}, got {}",
                opts.seconds
            ),
        ));
    }
    if opts.chords.is_empty() || opts.chords.len() > LEG_MAX_CHORDS {
        return Err((
            2,
            format!(
                "fixture-leg needs 1..={LEG_MAX_CHORDS} --chord values, got {}",
                opts.chords.len()
            ),
        ));
    }
    validate_burst_options(
        &opts.chords,
        opts.hover_probe || opts.corrupt_intent_store || opts.focus_follows_cursor,
    )
    .map_err(|e| (2, e))?;
    for chord in &opts.chords {
        if !matches!(
            chord.as_str(),
            DETACHED_FULLSCREEN_CHORD | DETACHED_FOCUS_STAY_CHORD | DETACHED_BORN_FULLSCREEN_CHORD
        ) && CompositeLeg::from_chord(chord).is_none()
            && burst_mode(chord).is_none()
            && crate::fixture_rapid::RapidKind::from_chord(chord).is_none()
            && crate::live_leg::required_scope(chord).is_none()
        {
            return Err((
                2,
                format!("fixture-leg: unknown --chord '{chord}' (see help)"),
            ));
        }
    }
    let born = opts.chords.as_slice() == [DETACHED_BORN_FULLSCREEN_CHORD];
    let detached = opts.chords.iter().any(|chord| {
        matches!(
            chord.as_str(),
            DETACHED_FULLSCREEN_CHORD | DETACHED_FOCUS_STAY_CHORD | DETACHED_BORN_FULLSCREEN_CHORD
        )
    });
    if detached {
        if opts.chords.len() != 1 {
            return Err((2, "a detached chord must be the only --chord".to_owned()));
        }
        if opts.preset != InputPreset::Authentic
            || opts.hover_probe
            || opts.corrupt_intent_store
            || opts.focus_follows_cursor
        {
            return Err((
                2,
                "detached chords need --preset authentic and refuse --hover-probe, --corrupt-intent-store and --focus-follows-cursor".to_owned(),
            ));
        }
    }
    if born && opts.seconds != LEG_MAX_SECONDS {
        return Err((
            2,
            format!(
                "detached-born-fullscreen is a user-clicked physical arm: it needs --seconds {LEG_MAX_SECONDS} (the product maximum) so the three prompted clicks fit the product lifetime, got {}",
                opts.seconds
            ),
        ));
    }
    if opts.chords.iter().any(|chord| chord == PAGER_SWITCH_CHORD)
        && (opts.chords.as_slice() != [PAGER_SWITCH_CHORD] || opts.corrupt_intent_store)
    {
        return Err((
            2,
            "pager-switch must run alone without a corrupt store".to_owned(),
        ));
    }
    // The explicit-Apply one-send arm is exactly one Compatible send-follow
    // with no other effect: it refuses every extra chord, an Authentic
    // preset (which writes holders), and the diagnostic probes before any
    // baseline, Space, or launch effect.
    if opts.chords.iter().any(|chord| chord == APPLY_SEND_CHORD) {
        if opts.chords.as_slice() != [APPLY_SEND_CHORD] {
            return Err((
                2,
                "apply-send must be the only --chord (exactly one send)".to_owned(),
            ));
        }
        if opts.preset != InputPreset::Compatible {
            return Err((
                2,
                "apply-send needs --preset compatible (no holder writes)".to_owned(),
            ));
        }
        if opts.hover_probe || opts.corrupt_intent_store || opts.focus_follows_cursor {
            return Err((
                2,
                "apply-send refuses --hover-probe, --corrupt-intent-store and --focus-follows-cursor"
                    .to_owned(),
            ));
        }
    }
    // The composite-readback qualification arm is exactly one Compatible
    // controller-only run: no product launches and nothing posts, so the
    // diagnostic probes and overrides that shape product evidence refuse
    // before any baseline, Space, or launch effect.
    if opts
        .chords
        .iter()
        .any(|chord| CompositeLeg::from_chord(chord).is_some())
    {
        if opts.chords.len() != 1 {
            return Err((2, "composite-readback must be the only --chord".to_owned()));
        }
        if opts.preset != InputPreset::Compatible {
            return Err((
                2,
                "composite-readback needs --preset compatible (qualification-only, no product launch)"
                    .to_owned(),
            ));
        }
        if opts.hover_probe || opts.corrupt_intent_store || opts.focus_follows_cursor {
            return Err((
                2,
                "composite-readback refuses --hover-probe, --corrupt-intent-store and --focus-follows-cursor"
                    .to_owned(),
            ));
        }
    }
    // The rapid workspace-selection arms stage controller-owned Desktops
    // and post space-mutating chords under Compatible only: Authentic
    // writes Desktop-N holders (system settings), which these arms never
    // do. Alone/incompatible-probe refusal already ran above.
    if let Some(arm) = opts
        .chords
        .iter()
        .find_map(|chord| crate::fixture_rapid::RapidKind::from_chord(chord))
    {
        if opts.preset != InputPreset::Compatible {
            return Err((
                2,
                "rapid workspace sequences need --preset compatible (no holder/settings writes)"
                    .to_owned(),
            ));
        }
        if opts.modifier != arm.modifier() {
            return Err((
                2,
                format!(
                    "{} needs --ctrl={}",
                    opts.chords[0],
                    arm.modifier().as_str()
                ),
            ));
        }
        validate_rapid_product_config(opts.preset, opts.modifier).map_err(|reason| {
            (
                2,
                format!("rapid workspace product configuration refused: {reason}"),
            )
        })?;
    }
    if opts.chords.len() < 2
        && opts
            .chords
            .iter()
            .any(|chord| chord == FLOAT_PLACEMENT_CHORD)
    {
        return Err((
            2,
            "float-placement needs a second fixture window".to_owned(),
        ));
    }
    // The hover probe needs one tall anchor plus a stacked pair; refuse the
    // shape before any baseline, Space, or launch effect (no run dir).
    if opts.hover_probe && opts.chords.len() < crate::fixture_hover::HOVER_MIN_WINDOWS {
        return Err((
            2,
            format!(
                "fixture-leg --hover-probe needs at least {} --chord values (one tall anchor plus a stacked pair), got {}",
                crate::fixture_hover::HOVER_MIN_WINDOWS,
                opts.chords.len()
            ),
        ));
    }
    // Operator settle validation refuses before any baseline or launch: a
    // bad window must never leave a created run directory behind.
    settle_ms(opts.seconds).map_err(|e| (2, e))?;
    // Check the signed fixture before creating a receipt or run directory;
    // the live fixture still gets its own identity and signature bind.
    let executable = std::env::current_exe()
        .map_err(|e| (2, format!("fixture-leg: executable path unreadable ({e})")))?;
    let fixture_override = std::env::var(FIXTURE_APP_ENV).ok();
    use crate::fixture_post::{FixtureTransport, LiveTransport};
    let fixture_bundle =
        preflight_fixture_bundle(&executable, fixture_override.as_deref(), signer, |exe| {
            LiveTransport.designated_tail(exe)
        })?;
    let _interrupt = crate::space_drag_diag_live::InterruptArmed::arm()
        .map_err(|e| (2, format!("fixture-leg: interrupt arm refused ({e})")))?;
    let result = if opts.chords.as_slice() == [DETACHED_FOCUS_STAY_CHORD] {
        run_fixture_case(
            &opts,
            &fixture_bundle,
            Some(DetachedDisplayRole::Main),
            false,
        )
    } else if born {
        run_fixture_case(&opts, &fixture_bundle, None, true)
    } else if detached {
        run_detached_cases(|role| run_fixture_case(&opts, &fixture_bundle, Some(role), false))
    } else {
        run_fixture_case(&opts, &fixture_bundle, None, false)
    };
    result.map(|report| report.to_string())
}

fn run_detached_cases(
    mut run: impl FnMut(DetachedDisplayRole) -> Result<serde_json::Value, (i32, String)>,
) -> Result<serde_json::Value, (i32, String)> {
    use serde_json::json;
    let mut completed = Vec::new();
    // Each case must finish and prove restoration before the next can take
    // a fresh baseline and claim its own receipt, fixture and product.
    for role in [DetachedDisplayRole::Main, DetachedDisplayRole::NonMain] {
        match run(role) {
            Ok(report) => completed.push(json!({"display_role": role.name(), "report": report})),
            Err((code, error)) => {
                let failure = serde_json::from_str::<serde_json::Value>(&error)
                    .unwrap_or(serde_json::Value::String(error));
                return Err((
                    code,
                    json!({
                        "arm": DETACHED_FULLSCREEN_CHORD,
                        "cases": completed,
                        "failed_display_role": role.name(),
                        "failure": failure,
                    })
                    .to_string(),
                ));
            }
        }
    }
    Ok(json!({"arm": DETACHED_FULLSCREEN_CHORD, "cases": completed}))
}

fn run_fixture_case(
    opts: &FixtureLegOpts,
    fixture_bundle: &std::path::Path,
    detached_role: Option<DetachedDisplayRole>,
    born: bool,
) -> Result<serde_json::Value, (i32, String)> {
    if (detached_role.is_some() || born) && crate::space_drag_diag_live::diag_interrupted() {
        return Err((
            1,
            "fixture-leg: interrupted before starting case".to_owned(),
        ));
    }
    let burst = opts.chords.first().and_then(|chord| burst_mode(chord));
    // Rapid arms reuse the burst retention/presentation plumbing: locked
    // sessions refuse, raw product evidence is kept, and failures retain
    // the receipt beside the teardown proof.
    let rapid = opts
        .chords
        .first()
        .and_then(|chord| crate::fixture_rapid::RapidKind::from_chord(chord));
    let traced = burst.is_some() || rapid.is_some();
    #[cfg(target_os = "macos")]
    if traced && crate::ffi::session_state().lock != crate::ffi::SessionLock::Unlocked {
        return Err((1, "fixture burst: session locked or unreadable".to_owned()));
    }
    // LiveLeg's native baseline uses the AppKit-initializing mode getter.
    let mut transport = LiveLegTransport::new();
    let mut leg = LiveLeg::begin(&mut transport, opts.seconds.saturating_add(60))?;
    #[cfg(target_os = "macos")]
    if traced {
        leg.keep_product_launch_evidence();
    }
    // From here every failure runs the teardown: finish consumes the leg.
    let outcome = run_leg_body(&mut leg, opts, fixture_bundle, detached_role, born);
    match outcome {
        Ok(reports) => {
            let LegReports {
                chords,
                hover_probe,
                owned_space,
                corrupt_store,
            } = reports;
            match leg.finish() {
                Ok(teardown) => {
                    let envelope = completed_envelope(
                        chords,
                        hover_probe,
                        owned_space,
                        corrupt_store,
                        serde_json::json!(teardown),
                    );
                    Ok(envelope)
                }
                Err(teardown) => {
                    // Chords were posted and proven before `finish`; keep
                    // their driver reports in the refusal so the completed
                    // posts stay auditable instead of being dropped with the
                    // teardown detail. The teardown body is already JSON;
                    // embed it as data when it parses (a malformed body stays
                    // a string).
                    let teardown_body = match serde_json::from_str::<serde_json::Value>(&teardown.1)
                    {
                        Ok(value) => value,
                        Err(_) => serde_json::Value::String(teardown.1),
                    };
                    let mut envelope = serde_json::json!({
                        "stage": "leg-finish",
                        "error": "chords posted but teardown refused",
                        "chords": chords,
                        "teardown": teardown_body,
                    });
                    if let Some(probe) = hover_probe {
                        envelope["hover_probe"] = probe;
                    }
                    if let Some(owned) = owned_space {
                        envelope["owned_space"] = owned;
                    }
                    Err((teardown.0, envelope.to_string()))
                }
            }
        }
        Err(error) => {
            if detached_role.is_some() || born || traced {
                // Keep the primary stop and the final restoration proof
                // together even when the measured sequence failed.
                let failure = serde_json::from_str::<serde_json::Value>(&error.1)
                    .unwrap_or(serde_json::Value::String(error.1));
                let failed_proof = failure
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| failure.as_str())
                    .unwrap_or("fixture setup or measurement proof refused");
                let teardown = leg.finish_retaining_receipt(failed_proof);
                return Err((
                    error.0,
                    serde_json::json!({"failure": failure, "teardown": teardown}).to_string(),
                ));
            }
            if let Err(teardown) = leg.finish() {
                eprintln!("fixture-leg teardown after failure: {}", teardown.1);
            }
            Err(error)
        }
    }
}

/// The leg body between begin and finish: owned run directory, fixture
/// LaunchServices launch plus announcement bind plus registration, owned
/// window spawn plus native join plus registration, product spawn plus
/// registration, executed return probe for space-mutating chords, then the
/// admitted driver posts. Any failure returns before the caller runs the
/// teardown.
fn run_leg_body(
    leg: &mut LiveLeg<LiveLegTransport>,
    opts: &FixtureLegOpts,
    fixture_bundle: &std::path::Path,
    detached_role: Option<DetachedDisplayRole>,
    born: bool,
) -> Result<LegReports, (i32, String)> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (leg, opts, fixture_bundle, detached_role, born);
        Err((
            2,
            "fixture-leg needs macOS (LaunchServices launch plus native joins)".to_owned(),
        ))
    }
    #[cfg(target_os = "macos")]
    {
        run_leg_body_macos(leg, opts, fixture_bundle, detached_role, born)
    }
}

/// Bounded harness pacing between fixture-side focus and synthetic posting:
/// give the input owner one fresh foreground attestation (250ms cadence)
/// before the single owned post. This does not supply AX focus evidence.
#[cfg(target_os = "macos")]
pub(crate) const FOCUS_SETTLE_MS: u64 = 500;

/// Bounded wait for the one-send arm's product-side drain evidence
/// (milliseconds): the product emits the effect refusal and the drain
/// settlement from its own effect owner, so a missing terminal within this
/// window is a refusal, never a retry.
#[cfg(target_os = "macos")]
pub(crate) const ONE_SEND_EVIDENCE_WAIT_MS: u64 = 10_000;

/// One-send arm pre-spawn state: the established owned source and the exact
/// source/target pin.
#[cfg(target_os = "macos")]
struct OneSendSetup {
    source: PostOnlyOwnedSpace,
    pin: OneSendPin,
}

/// Read one Desktop-N holder read-only through the live session SPI
/// (`true` = enabled). No writes, no plist, no settings adjustment; an
/// unreadable holder refuses instead of guessing.
#[cfg(target_os = "macos")]
fn read_one_send_holder(desktop: u32) -> Result<bool, (i32, String)> {
    use crate::desktop_shortcuts::{DesktopShortcutStore, LiveStore, desktop_symbolic_id};
    let symbolic = desktop_symbolic_id(desktop).ok_or_else(|| {
        (
            1,
            format!("fixture-leg one-send: Desktop-{desktop} has no symbolic holder; refusing"),
        )
    })?;
    LiveStore::new().read(symbolic).map(|entry| entry.enabled).map_err(|e| {
        (
            1,
            format!(
                "fixture-leg one-send: Desktop-{desktop} holder unreadable ({e}); refusing without posting"
            ),
        )
    })
}

/// Bounded product-stderr scan for the one-send arm: the per-drain effect
/// refusal for exactly the pinned target must name the native holder stage
/// with zero posts, plus its drain settlement; both lines are returned
/// verbatim as evidence. Any other terminal for the target returns early so
/// the caller refuses without retry. Only send/gate lines are captured. A
/// latched SIGINT/SIGTERM returns unaccepted evidence so the caller restores
/// without another post.
#[cfg(target_os = "macos")]
fn await_one_send_refusal(stderr_log: &std::path::Path, target: u64) -> (bool, Vec<String>) {
    let effect = format!("tiler-macos send effect refused target={target} ");
    let settled = format!("tiler-macos send settled target={target} outcome=Refused complete=true");
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_millis(ONE_SEND_EVIDENCE_WAIT_MS);
    loop {
        if crate::space_drag_diag_live::diag_interrupted() {
            return (false, Vec::new());
        }
        let lines: Vec<String> = std::fs::read_to_string(stderr_log)
            .map(|raw| {
                raw.lines()
                    .filter(|line| {
                        (line.starts_with("tiler-macos") && line.contains("send"))
                            || line.contains("fixture gate")
                    })
                    .take(32)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let native = lines.iter().any(|line| {
            line.starts_with(&effect)
                && line.contains(" stage=holder-chord ")
                && line.contains(" reason=holder-disabled ")
                && line.contains(" dposts=md:0 mu:0 kd:0 ku:0")
        });
        let other = lines
            .iter()
            .any(|line| line.starts_with(&effect) && !native);
        if (native && lines.iter().any(|line| line == &settled)) || other {
            return (native, lines);
        }
        if std::time::Instant::now() >= deadline {
            return (false, lines);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Bounded window evidence for one membership read (wid plus observed SIDs
/// or the read failure; no titles).
#[cfg(target_os = "macos")]
fn windows_json(observed: &[WindowMembership]) -> serde_json::Value {
    observed
        .iter()
        .map(|(wid, spaces)| match spaces {
            Ok(spaces) => serde_json::json!({"wid": wid, "spaces": spaces}),
            Err(error) => serde_json::json!({"wid": wid, "membership_error": error}),
        })
        .collect::<Vec<_>>()
        .into()
}

/// Run the one-send arm after the product/driver bind: fresh pin/holder/
/// membership recheck, exactly one focus plus one send-follow post, then
/// the product's own per-drain holder refusal and unchanged membership as
/// the acceptance evidence. Never retries a post.
#[cfg(target_os = "macos")]
fn run_one_send_arm(
    leg: &mut LiveLeg<LiveLegTransport>,
    driver: &crate::fixture_post::FixtureDriver<'_, crate::fixture_post::LiveTransport>,
    joined: &[(String, u32)],
    arm: &OneSendSetup,
    product_dir: &std::path::Path,
    modifier: ProbeModifier,
) -> Result<serde_json::Value, (i32, String)> {
    let refuse = |error: &str, extra: serde_json::Value| -> (i32, String) {
        let mut body = serde_json::json!({
            "stage": "one-send-arm",
            "error": error,
            "pin": arm.pin.evidence(),
            "owned_source": arm.source.evidence(),
        });
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                body.insert(key.clone(), value.clone());
            }
        }
        (1, body.to_string())
    };
    // Fresh recheck immediately before posting: the same exact pin, an
    // empty distinct target, a still-disabled holder, and the joined
    // windows still readable on the pinned owned source.
    let before_row = leg.transport_mut().space_snapshot().map_err(|e| {
        refuse(
            "one-send: fresh row unreadable before posting; refusing",
            serde_json::json!({"detail": e.to_string()}),
        )
    })?;
    let row = before_row.displays.first().ok_or_else(|| {
        refuse(
            "one-send: fresh row has no display before posting; refusing",
            serde_json::json!({}),
        )
    })?;
    let pin = pin_one_send(
        row,
        &[arm.pin.source, arm.pin.target],
        arm.pin.source,
        arm.pin.target,
    )
    .map_err(|e| {
        refuse(
            &format!("one-send: pin drift before posting ({e})"),
            serde_json::json!({}),
        )
    })?;
    if pin != arm.pin {
        return Err(refuse(
            "one-send: source/target pin drifted before posting; refusing",
            serde_json::json!({}),
        ));
    }
    if read_one_send_holder(pin.desktop).map_err(|(_, e)| refuse(&e, serde_json::json!({})))? {
        return Err(refuse(
            "one-send: Desktop-N holder became enabled before posting; a native holder refusal is no longer guaranteed; refusing without posting or writing settings",
            serde_json::json!({}),
        ));
    }
    leg.transport_mut()
        .space_require_empty(pin.target)
        .map_err(|e| {
            refuse(
                "one-send: pinned owned target is not empty before posting; refusing",
                serde_json::json!({"detail": e}),
            )
        })?;
    match await_joined_on_owned_space(joined, pin.source) {
        Ok(()) => {}
        Err(PlacementWait::Interrupted) => {
            return Err(refuse(
                "one-send: interrupted (SIGINT/SIGTERM latched) before the pre-post placement proof settled; restoring without posting",
                serde_json::json!({}),
            ));
        }
        Err(PlacementWait::Drift(observed)) => {
            return Err(refuse(
                "one-send: joined fixture windows are not readable on the pinned owned source before posting; refusing",
                serde_json::json!({"windows": windows_json(&observed)}),
            ));
        }
    }
    let Some((caller, wid)) = joined.first() else {
        return Err(refuse(
            "one-send: no joined fixture window; refusing",
            serde_json::json!({}),
        ));
    };
    // Exactly one focus and exactly one product send-follow chord post
    // (one key-down/up pair); no other input or settings effect.
    driver.focus(caller, *wid)?;
    settle_hold(FOCUS_SETTLE_MS)?;
    let post: serde_json::Value =
        serde_json::from_str(&driver.post(caller, *wid, &pin.send_chord, modifier)?).map_err(
            |e| {
                refuse(
                    "one-send: post report unparsable; refusing without retry",
                    serde_json::json!({"detail": e.to_string()}),
                )
            },
        )?;
    if post.get("outcome").and_then(serde_json::Value::as_str) != Some("posted") {
        return Err(refuse(
            "one-send: fixture chord post did not report posted; refusing without retry",
            serde_json::json!({"post": post}),
        ));
    }
    // Acceptance evidence is the product's own effect-owner drain refusal
    // for this exact target plus its Refused settlement, read from the
    // product stderr log.
    let (accepted, product_lines) =
        await_one_send_refusal(&product_dir.join("stderr.log"), pin.target);
    if crate::space_drag_diag_live::diag_interrupted() {
        return Err(refuse(
            "one-send: interrupted (SIGINT/SIGTERM latched) before the per-drain holder refusal settled; restoring without retry",
            serde_json::json!({"post": post, "product_lines": product_lines}),
        ));
    }
    if !accepted {
        return Err(refuse(
            "one-send: no per-drain native holder refusal observed; refusing without retry",
            serde_json::json!({"post": post.clone(), "product_lines": product_lines}),
        ));
    }
    // Unchanged membership after the refused drain: windows still on the
    // pinned source, the distinct target still empty, the source still
    // current (no moved window, no workspace effect).
    let placement = match await_joined_on_owned_space(joined, pin.source) {
        Ok(()) => None,
        Err(PlacementWait::Interrupted) => {
            return Err(refuse(
                "one-send: interrupted (SIGINT/SIGTERM latched) before the post-post membership proof settled; restoring",
                serde_json::json!({"post": post, "product_lines": product_lines}),
            ));
        }
        Err(PlacementWait::Drift(observed)) => Some(observed),
    };
    let target_empty = leg.transport_mut().space_require_empty(pin.target);
    let source_current_after = leg
        .transport_mut()
        .space_snapshot()
        .map(|topology| {
            topology
                .displays
                .first()
                .is_some_and(|row| row.current == pin.source)
        })
        .unwrap_or(false);
    if placement.is_some() || target_empty.is_err() || !source_current_after {
        let observed = placement.unwrap_or_default();
        return Err(refuse(
            "one-send: fixture membership or pinned source current changed after the post; refusing",
            serde_json::json!({
                "post": post,
                "product_lines": product_lines,
                "windows": windows_json(&observed),
                "target_empty_after": target_empty.is_ok(),
                "source_current_after": source_current_after,
            }),
        ));
    }
    Ok(serde_json::json!({
        "chord": APPLY_SEND_CHORD,
        "preset": "compatible",
        "pin": pin.evidence(),
        "owned_source": arm.source.evidence(),
        "gate": {
            "owned_sids": [pin.source, pin.target],
            "starting_space_granted": false,
        },
        "holder_enabled": false,
        "post": post,
        "product_lines": product_lines,
        "membership_unchanged": true,
        "source_current_after": source_current_after,
        "target_empty_after": true,
        "workspace_effect_posts": 0,
    }))
}

/// macOS-only leg body (see [`run_leg_body`]).
/// One detached controller lifetime: prepare the owned Desktops and fixture
/// windows before launch, publish the product with stage timing, bind one
/// space-mutating admission, and let the arm measure its posts. The
/// any-display arm also pre-creates the two trailing targets and the main
/// display's owned source before launch, and measures the trailing reuse legs
/// after the detached ones.
#[cfg(target_os = "macos")]
fn run_detached_fullscreen(
    leg: &mut LiveLeg<LiveLegTransport>,
    opts: &FixtureLegOpts,
    product_dir: &std::path::Path,
    announcement: &str,
    parsed: &crate::fixture_post::FixtureAnnouncement,
    nonce: &str,
    role: DetachedDisplayRole,
) -> Result<LegReports, (i32, String)> {
    use crate::live_leg::PendingLaunch;
    let bundle = product_bundle_path().map_err(|e| (2, e))?;
    let prepared = crate::fixture_detached_away::prepare(
        leg,
        parsed.pid,
        &parsed.socket,
        nonce,
        announcement,
        &opts.signer,
        role,
        opts.chords.as_slice() == [DETACHED_FOCUS_STAY_CHORD],
    )?;
    let owned_sids = prepared.owned_sids();
    let starting = prepared.starting_sid();
    let run_id = format!(
        "fixture-leg-detached-fullscreen-{}-{}-{starting}",
        role.name(),
        std::process::id()
    );
    std::fs::write(product_dir.join("run-id"), format!("{run_id}\n"))
        .map_err(|e| (1, format!("fixture-leg: product run-id refused ({e})")))?;
    leg.note_pending_launch(PendingLaunch {
        run_dir: product_dir.to_path_buf(),
        expected_bundle: crate::BUNDLE_ID.to_owned(),
        what: "product",
    });
    let mut argv = product_argv(
        opts.seconds,
        opts.preset,
        opts.modifier,
        opts.focus_follows_cursor,
        product_dir,
        &owned_sids,
        Some(starting),
    );
    // The committed settings file may select `current` (or `off`), which
    // would hide the non-current owned Desktop the oracle proves; the CLI
    // wins over the file, so pin the full row set for this arm only. The
    // preset, scope and seconds stay exactly as `product_argv` built them.
    argv.push("--workspace-indicator".to_owned());
    argv.push("all".to_owned());
    let store_dir = product_dir.join(ISOLATED_STORE_LEAF);
    let product =
        match launch_product_ls(leg, &bundle, product_dir, &store_dir, &argv, &run_id, true) {
            Ok(product) => product,
            Err(e) => {
                let _ = leg.resolve_pending_absence("product");
                return Err((1, e));
            }
        };
    leg.register_product_ls(product)?;
    let chord = prepared.select_chord();
    let admission = leg.admit(parsed.pid, Some(&chord))?;
    let driver = crate::fixture_post::FixtureDriver::bind(
        &crate::fixture_post::LiveTransport,
        announcement,
        nonce,
        &opts.signer,
        admission,
    )?;
    let report = crate::fixture_detached_away::run(
        leg,
        &driver,
        parsed.pid,
        &prepared,
        product_dir,
        opts.modifier,
        opts.preset,
    )?;
    Ok(LegReports {
        chords: vec![report],
        hover_probe: None,
        owned_space: None,
        corrupt_store: None,
    })
}

#[cfg(target_os = "macos")]
fn run_born_detached_fullscreen(
    leg: &mut LiveLeg<LiveLegTransport>,
    opts: &FixtureLegOpts,
    product_dir: &std::path::Path,
    announcement: &str,
    parsed: &crate::fixture_post::FixtureAnnouncement,
    nonce: &str,
) -> Result<LegReports, (i32, String)> {
    use crate::live_leg::PendingLaunch;
    let bundle = product_bundle_path().map_err(|e| (2, e))?;
    let prepared = crate::fixture_detached_away::born::prepare_born(
        leg,
        parsed.pid,
        &parsed.socket,
        nonce,
        announcement,
        &opts.signer,
    )?;
    let owned_sids = prepared.owned_sids();
    let starting = prepared.starting_sid();
    // Everything after the born surface is proved but before run_born owns
    // its lifecycle finish is wrapped: on failure with provable product
    // absence the surface retires through the authenticated windowed exit
    // (recover_unlaunched) instead of an Unsafe handoff; the original
    // error is returned unchanged either way.
    let transport = crate::fixture_post::LiveTransport;
    let launched = (|| -> Result<
        crate::fixture_post::FixtureDriver<'_, crate::fixture_post::LiveTransport>,
        (i32, String),
    > {
    let run_id = format!(
        "fixture-leg-detached-born-fullscreen-{}-{starting}",
        std::process::id()
    );
    std::fs::write(product_dir.join("run-id"), format!("{run_id}\n"))
        .map_err(|e| (1, format!("fixture-leg: product run-id refused ({e})")))?;
    // Publish the exact detached registration BEFORE the product starts:
    // the surface/member were proved native before it existed, so the
    // gate file must precede its first native dispatch.
    prepared.registration().publish(product_dir).map_err(|e| {
        (
            1,
            format!("fixture-leg: detached registration refused ({e})"),
        )
    })?;
    leg.note_pending_launch(PendingLaunch {
        run_dir: product_dir.to_path_buf(),
        expected_bundle: crate::BUNDLE_ID.to_owned(),
        what: "product",
    });
    let mut argv = product_argv(
        opts.seconds,
        opts.preset,
        opts.modifier,
        opts.focus_follows_cursor,
        product_dir,
        &owned_sids,
        Some(starting),
    );
    argv.push("--workspace-indicator".to_owned());
    argv.push("all".to_owned());
    let store_dir = product_dir.join(ISOLATED_STORE_LEAF);
    let product = match launch_product_ls(leg, &bundle, product_dir, &store_dir, &argv, &run_id, true) {
        Ok(product) => product,
        Err(e) => {
            let _ = leg.resolve_pending_absence("product");
            return Err((1, e));
        }
    };
    leg.register_product_ls(product)?;
    let chord = prepared.select_chord();
    let admission = leg.admit(parsed.pid, Some(&chord))?;
    crate::fixture_post::FixtureDriver::bind(
        &transport,
        announcement,
        nonce,
        &opts.signer,
        admission,
    )
    })();
    let driver = match launched {
        Ok(driver) => driver,
        Err(error) => {
            let _ = crate::fixture_detached_away::born::recover_unlaunched(
                leg,
                &prepared,
                announcement,
                nonce,
                &opts.signer,
            );
            return Err(error);
        }
    };
    let report = crate::fixture_detached_away::born::run_born(
        leg,
        &driver,
        parsed.pid,
        &prepared,
        product_dir,
        opts.modifier,
        opts.preset,
    )?;
    Ok(LegReports {
        chords: vec![report],
        hover_probe: None,
        owned_space: None,
        corrupt_store: None,
    })
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_lines)]
fn run_leg_body_macos(
    leg: &mut LiveLeg<LiveLegTransport>,
    opts: &FixtureLegOpts,
    fixture_bundle: &std::path::Path,
    detached_role: Option<DetachedDisplayRole>,
    born: bool,
) -> Result<LegReports, (i32, String)> {
    use crate::live_leg::PendingLaunch;
    let detached = detached_role.is_some() || born;
    let burst = burst_mode(&opts.chords[0]);
    let socket_windows = match burst {
        Some(BurstMode::Socket { windows, main_only }) => Some((windows, main_only)),
        _ => None,
    };
    let frame_burst = match burst {
        Some(BurstMode::Chords {
            kind,
            windows,
            actions,
        }) => Some((kind, windows, actions)),
        _ => None,
    };
    let rapid = opts
        .chords
        .first()
        .and_then(|chord| crate::fixture_rapid::RapidKind::from_chord(chord));
    // Burst/rapid pre-setup shell presentation: captured before the owned
    // Desktop, fixture launch or any effect, and compared at both
    // checkpoints. Unreadable evidence refuses before setup and retains its
    // readable readings in the failure body.
    if burst.is_some() || rapid.is_some() {
        let presentation_baseline = crate::fixture_presentation::baseline()?;
        leg.set_shell_presentation_baseline(presentation_baseline);
    }
    if detached {
        // Capture the exact pre-arm pointer before fixture setup. The
        // any-display arm never moves it, including at teardown. The
        // born-fullscreen arm is the exception: the operator's own
        // prompted clicks move the real pointer, so it fences nothing.
        if !born {
            let pointer = crate::synth::cursor_position().ok_or_else(|| {
                (
                    1,
                    "detached acceptance: starting pointer unreadable; refusing".to_owned(),
                )
            })?;
            leg.require_unchanged_pointer(pointer);
        }
        // Install the teardown guard before any setup effect; it retains the
        // bounded product log unless every owned removal is proved.
        leg.note_detached_acceptance();
    }
    // Owned private run directory first (before ANY fixture/product/Space
    // effect): a refusal aborts with zero effects.
    let run_dir = create_owned_run_dir("run").map_err(|e| (2, e))?;
    let product_dir = run_dir.join("product");
    if detached {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&product_dir)
            .map_err(|e| (1, format!("fixture-leg: product dir refused ({e})")))?;
    } else {
        std::fs::create_dir(&product_dir)
            .map_err(|e| (1, format!("fixture-leg: product dir refused ({e})")))?;
    }
    if opts.corrupt_intent_store {
        crate::fixture_corrupt_store::pre_seed(&product_dir)?;
    }
    // Pending fixture launch BEFORE `open`: any post-open/pre-bind failure
    // below holds residue until the identity joins or absence proves, and
    // finish can never report clean over it. The checked path was resolved
    // before the leg began, so no pending launch can strand on it.
    leg.note_pending_launch(PendingLaunch {
        run_dir: run_dir.clone(),
        expected_bundle: FIXTURE_SCOPE.to_owned(),
        what: "fixture",
    });
    // Fixture launch through LaunchServices (exact fixture scope enforced
    // at bind, never by path trust). Only rapid arms launch the
    // all-desktops fixture; every other arm keeps the ordinary launch.
    if let Err(e) = launch_fixture_bundle(fixture_bundle, &run_dir, rapid.is_some()) {
        let _ = leg.resolve_pending_absence("fixture");
        return Err((1, e));
    }
    let announcement = read_announcement(&run_dir).map_err(|e| (1, e))?;
    let parsed = crate::fixture_post::parse_fixture_announcement(&announcement)
        .map_err(|e| (1, format!("fixture-leg: announcement refused: {e}")))?;
    // Identity before registration: exact fixture scope (direct-binary
    // launches carry no bundle identity and refuse here), readable
    // executable plus LaunchServices launch date.
    let identity = crate::fixture_post::fixture_process_identity(parsed.pid)
        .map_err(|e| (1, format!("fixture-leg: identity unreadable ({e})")))?;
    match identity.bundle.as_deref() {
        Some(bundle) if bundle == FIXTURE_SCOPE => {}
        _ => {
            return Err((
                1,
                "fixture-leg: live bundle is not the signed fixture scope; refusing".to_owned(),
            ));
        }
    }
    let (exe, launch) = match (identity.exe, identity.launch) {
        (Some(exe), Some(launch)) if !exe.is_empty() && !launch.is_empty() => (exe, launch),
        _ => {
            return Err((
                1,
                "fixture-leg: executable or launch date unreadable (no LaunchServices lifetime); refusing"
                    .to_owned(),
            ));
        }
    };
    // Nonce claim must equal the announcement (the only nonce source).
    let nonce = read_run_nonce(&run_dir).map_err(|e| (1, e))?;
    if nonce != parsed.nonce {
        return Err((
            1,
            "fixture-leg: nonce mismatch (stale or foreign run); refusing".to_owned(),
        ));
    }
    // Socket-burst and rapid arms additionally pin the exact launch join
    // (canonical bundle executable plus the owned run-dir socket) before
    // registering the fixture: the all-desktops rapid launch is bound at
    // least as strongly as the ordinary one, never more loosely.
    if (socket_windows.is_some() || rapid.is_some())
        && (std::path::Path::new(&parsed.socket) != run_dir.join("fixture.sock")
            || !std::fs::canonicalize(&exe).is_ok_and(|actual| {
                std::fs::canonicalize(fixture_bundle.join(FIXTURE_EXE_REL))
                    .is_ok_and(|expected| expected == actual)
            }))
    {
        let arm = if rapid.is_some() {
            "rapid"
        } else {
            "socket-burst"
        };
        return Err((1, format!("{arm}: fixture launch identity did not join")));
    }
    let fixture = FixtureRecord {
        pid: parsed.pid,
        exe,
        launch,
        socket_path: parsed.socket.clone(),
        run_dir: run_dir.clone(),
    };
    leg.register_fixture(fixture.clone())?;
    leg.transport_mut()
        .set_fixture_control(parsed.socket.clone(), run_dir.clone());
    if let [chord] = opts.chords.as_slice()
        && let Some(mode) = CompositeLeg::from_chord(chord)
    {
        // Dispatch identity join (mirrors the socket-burst join above):
        // the canonical fixture executable must be the bundle executable
        // and its designated requirement must equal the expected signer,
        // so this mutation-capable arm never runs under an identity the
        // operator did not pin.
        {
            use crate::fixture_post::{FixtureTransport, LiveTransport};
            let joined = std::fs::canonicalize(&fixture.exe).is_ok_and(|actual| {
                std::fs::canonicalize(fixture_bundle.join(FIXTURE_EXE_REL))
                    .is_ok_and(|expected| expected == actual)
            });
            if !joined || std::path::Path::new(&parsed.socket) != run_dir.join("fixture.sock") {
                return Err((
                    1,
                    "composite-readback: fixture launch identity did not join; refusing".to_owned(),
                ));
            }
            let tail = LiveTransport
                .designated_tail(&fixture.exe)
                .map_err(|e| (1, format!("composite-readback: {e}")))?;
            if tail != opts.signer.trim() {
                return Err((
                    1,
                    "composite-readback: designated requirement mismatch (not the expected fixture signer); refusing"
                        .to_owned(),
                ));
            }
        }
        let report = crate::fixture_composite::run(leg, mode, &fixture, &nonce)?;
        return Ok(LegReports {
            chords: vec![report],
            hover_probe: None,
            owned_space: None,
            corrupt_store: None,
        });
    }
    if born {
        return run_born_detached_fullscreen(
            leg,
            opts,
            &product_dir,
            &announcement,
            &parsed,
            &nonce,
        );
    }
    if let Some(role) = detached_role {
        return run_detached_fullscreen(
            leg,
            opts,
            &product_dir,
            &announcement,
            &parsed,
            &nonce,
            role,
        );
    }
    let product_bundle = product_bundle_path().map_err(|e| (2, e))?;
    // Owned windows: one caller per chord, spawned through the control
    // socket, then joined to native window IDs before anything posts.
    // Registration precedes action: unjoined callers refuse with no posts.
    let window_count = frame_burst.map_or(opts.chords.len(), |(_, windows, _)| windows);
    let callers: Vec<String> = (0..window_count).map(|i| format!("w{i}")).collect();
    let apply_send = opts.chords.as_slice() == [APPLY_SEND_CHORD];
    let needs_probe = !apply_send
        && opts
            .chords
            .iter()
            .any(|chord| required_scope(chord) == Some(AdmissionScope::SpaceMutating));
    // Post-only legs driven by this controller run on one controller-owned
    // Space beyond the fresh occupancy inventory, so no chord can post on a
    // user Space. The return route is proven by execution first (it also
    // proves the teardown restore), then the fresh row/inventory, the single
    // append, and the switch. Mixed or space-mutating legs keep the existing
    // ordering below exactly.
    // The controller-only burst aliases are not in the post vocabulary:
    // they are post-only arms by construction (every action is a directional
    // chord, which the driver admits under the same PostOnly scope).
    let post_only = frame_burst.is_some()
        || (!opts.chords.is_empty()
            && opts
                .chords
                .iter()
                .all(|chord| required_scope(chord) == Some(AdmissionScope::PostOnly)));
    let mut owned_sids: Vec<u64> = Vec::new();
    let mut starting_sid: Option<u64> = None;
    let mut owned_space: Option<PostOnlyOwnedSpace> = None;
    let mut pager_destination = None;
    let mut rapid_setup: Option<crate::fixture_rapid::RapidSetup> = None;
    let mut one_send: Option<OneSendSetup> = None;
    let mut socket_placement = if let Some((_, main_only)) = socket_windows {
        let placement = crate::fixture_socket_burst::prepare(leg, main_only)?;
        owned_sids.extend(placement.spaces.iter().map(|space| space.sid));
        starting_sid = Some(placement.spaces[0].starting_sid);
        Some(placement)
    } else {
        None
    };
    // Socket calibration before the post-setup checkpoint and product launch:
    // bind the same driver the detached arms bind (one signature check), then
    // prove one fixture window per owned Desktop through the shared
    // spawn/place path with the nonce-gated frame setter, record each window's
    // CG bounds and exact expected/observed SID, and close only those
    // calibrations through the guarded socket. A wrong or unreadable placement
    // refuses before the product exists; the receipt rides the report and any
    // later refusal.
    if let Some(placement) = socket_placement.as_mut() {
        let admission = leg.admit(parsed.pid, None)?;
        let driver = crate::fixture_post::FixtureDriver::bind(
            &crate::fixture_post::LiveTransport,
            &announcement,
            &nonce,
            &opts.signer,
            admission,
        )?;
        placement.calibrate(leg, &fixture, &nonce, &driver)?;
    }
    if apply_send {
        // One-send explicit-Apply arm: prove the return route, establish
        // and switch to a controller-owned source, append exactly one
        // distinct owned target, then pin both from the fresh row. The
        // target's observed row position names the send chord, so no user
        // Space ordinal is ever hardcoded. The baseline starting Space is
        // recorded by the establishment but deliberately not granted to the
        // product: this arm's authority is exactly the two owned Spaces.
        let established = establish_post_only_owned_space(leg)?;
        owned_sids.push(established.sid);
        let created = leg.transport_mut().space_create(0).map_err(|e| {
            (
                1,
                format!("fixture-leg: one-send owned target creation refused ({e})"),
            )
        })?;
        // Register before any later refusal so teardown removes exactly the
        // owned target.
        leg.note_owned_space(0, created.sid);
        owned_sids.push(created.sid);
        if let Some(shortfall) = created.mc.shortfall_text("one-send owned target create") {
            return Err((
                1,
                format!("fixture-leg: one-send owned target creation: {shortfall}"),
            ));
        }
        leg.transport_mut()
            .space_require_empty(created.sid)
            .map_err(|e| {
                (
                    1,
                    format!("fixture-leg: one-send owned target is not empty ({e}); refusing"),
                )
            })?;
        let after = leg.transport_mut().space_snapshot().map_err(|e| {
            (
                1,
                format!("fixture-leg: one-send fresh row unreadable ({e}); refusing"),
            )
        })?;
        let row = after.displays.first().ok_or_else(|| {
            (
                1,
                "fixture-leg: one-send fresh row has no display; refusing".to_owned(),
            )
        })?;
        let pin =
            pin_one_send(row, &owned_sids, established.sid, created.sid).map_err(|e| (1, e))?;
        // Read-only holder preflight: the arm's acceptance requires a native
        // holder refusal, so an enabled holder stops before any spawn/post
        // (this arm never writes settings, so it cannot make it refusal).
        if read_one_send_holder(pin.desktop)? {
            return Err((
                1,
                serde_json::json!({
                    "stage": "one-send-holder",
                    "error": "one-send: Desktop-N holder is enabled, so a native holder refusal is not guaranteed; refusing before spawn or post without writing settings",
                    "pin": pin.evidence(),
                })
                .to_string(),
            ));
        }
        one_send = Some(OneSendSetup {
            source: established.evidence,
            pin,
        });
    } else if post_only {
        let established = establish_post_only_owned_space(leg)?;
        owned_sids.push(established.sid);
        starting_sid = Some(established.starting_sid);
        owned_space = Some(established.evidence);
        if opts.chords.as_slice() == [PAGER_SWITCH_CHORD] {
            let created = leg.transport_mut().space_create(0).map_err(|e| (1, e))?;
            leg.note_owned_space(0, created.sid);
            if let Some(shortfall) = created.mc.shortfall_text("fixture pager destination") {
                return Err((1, shortfall));
            }
            leg.transport_mut()
                .space_require_empty(created.sid)
                .map_err(|e| (1, e))?;
            owned_sids.push(created.sid);
            pager_destination = Some((established.sid, created.sid));
        }
    } else if let Some(kind) = rapid {
        // Rapid arm: cursor pin plus capacity check, then the shared
        // post-only establishment (proved return route, fresh occupancy)
        // whose append is the first ring SID, then four contiguous
        // appends; every staged SID rides the product gate flags, and
        // the established post-only evidence below re-proves membership
        // and current before the product launches and again before any post.
        let setup = crate::fixture_rapid::stage(leg, kind)?;
        owned_sids.extend(setup.sids().iter().copied());
        starting_sid = Some(setup.starting_sid());
        owned_space = Some(setup.first_evidence());
        rapid_setup = Some(setup);
    }
    let joined = if socket_placement.is_some() {
        Vec::new()
    } else {
        spawn_join_owned_windows(leg, parsed.pid, &parsed.socket, &nonce, &callers)
            .map_err(|e| (1, e))?
    };
    // Rapid placement is proven before the product launches too, but on
    // the all-desktops shape instead: the exact joined WID's fresh
    // membership must cover all five staged owned SIDs (explicit
    // multi-membership or the unhomed/unknown-home read; the empty read
    // alone proves no coverage — calibration proves it independently).
    // A singleton or partial membership refuses here, before any
    // reliance on it;
    // membership itself is never foreground evidence.
    if let Some(setup) = rapid_setup.as_mut() {
        let Some(wid) = joined.first().map(|(_, wid)| *wid) else {
            return Err((
                1,
                "rapid: no joined owned window for all-desktops placement; refusing".to_owned(),
            ));
        };
        match crate::fixture_owned_space::await_window_covering_owned_spaces(wid, setup.sids()) {
            Ok(observed) => setup.note_membership(wid, &observed),
            Err(PlacementWait::Interrupted) => {
                return Err((
                    1,
                    "fixture-leg: interrupted (SIGINT/SIGTERM latched); restoring".to_owned(),
                ));
            }
            Err(PlacementWait::Drift(observed)) => {
                let evidence = setup.first_evidence();
                return Err((
                    1,
                    post_only_placement_refusal(
                        &evidence,
                        &observed,
                        "rapid fixture window membership does not cover the five staged owned SIDs before product launch; refusing without posting",
                        None,
                    )
                    .to_string(),
                ));
            }
        }
    }
    // Post-only placement is proven before the product launches: every
    // joined window must be readable on the owned Space, so no later chord
    // can post on a user Space. Rapid arms are exempted here only because
    // the covering proof above replaced it for them.
    if let Some(evidence) = &owned_space
        && rapid_setup.is_none()
        && let Err(wait) = await_joined_on_owned_space(&joined, evidence.sid())
    {
        let Some(observed) = wait.drift() else {
            return Err((
                1,
                "fixture-leg: interrupted (SIGINT/SIGTERM latched); restoring".to_owned(),
            ));
        };
        return Err((
            1,
            post_only_placement_refusal(
                evidence,
                &observed,
                "post-only fixture windows are not readable on the owned Space before product launch; refusing without posting",
                None,
            )
            .to_string(),
        ));
    }
    // One-send placement is proven before the product launches too: every
    // joined window must be readable on the pinned owned source.
    if let Some(arm) = &one_send
        && let Err(wait) = await_joined_on_owned_space(&joined, arm.pin.source)
    {
        let Some(observed) = wait.drift() else {
            return Err((
                1,
                "fixture-leg: interrupted (SIGINT/SIGTERM latched); restoring".to_owned(),
            ));
        };
        return Err((
            1,
            serde_json::json!({
                "stage": "one-send-arm",
                "error": "one-send fixture windows are not readable on the pinned owned source before product launch; refusing without posting",
                "pin": arm.pin.evidence(),
                "owned_source": arm.source.evidence(),
                "windows": windows_json(&observed),
            })
            .to_string(),
        ));
    }
    // Burst/rapid post-setup shell-presentation checkpoint: the owned-Desktop
    // proof above covers logical current/membership/focus only. Refuse
    // before the product launches or the burst dispatches when Mission
    // Control is open or any exactly joined display lacks a readable
    // onscreen desktop surface. The blocking receipt is retained by the
    // burst failure path.
    let burst_presentation = if burst.is_some() || rapid.is_some() {
        let baseline = leg.shell_presentation_baseline().ok_or_else(|| {
            (
                1,
                "burst shell-presentation baseline is missing before the post-setup checkpoint"
                    .to_owned(),
            )
        })?;
        let proof = crate::fixture_presentation::check(
            crate::fixture_presentation::Checkpoint::PostSetup,
            Some(baseline),
        )?;
        leg.note_burst_evidence(serde_json::json!({"post_setup": {"shell_presentation": &proof}}));
        Some(proof)
    } else {
        None
    };
    // RightOnce calibration, before the product launches: one focus,
    // then native foreground qualified on every owned Desktop through
    // guarded `space_goto` probes with no refocus between them, and a
    // return to owned position 1 so the fresh product's Previous
    // history is unchanged. Binds its own short-lived driver like the
    // socket-burst calibration (single bind-time signature check); the
    // measured run binds a fresh driver after launch as before. Any
    // probe refusal stops the leg here, before the product exists.
    if rapid_setup
        .as_ref()
        .is_some_and(|setup| setup.is_right_once())
    {
        let admission = leg.admit(parsed.pid, None)?;
        let driver = crate::fixture_post::FixtureDriver::bind(
            &crate::fixture_post::LiveTransport,
            &announcement,
            &nonce,
            &opts.signer,
            admission,
        )?;
        let setup = rapid_setup
            .as_ref()
            .expect("right-once setup checked above");
        let report =
            crate::fixture_rapid::calibrate_right_once(leg, &driver, setup, &joined, parsed.pid)?;
        rapid_setup
            .as_mut()
            .expect("right-once setup checked above")
            .attach_calibration(report);
    }
    // Executed return probe before any space-mutating chord, and before
    // the product starts (fewer moving parts during the proof; the holder
    // baseline captured at begin still precedes the Authentic ensure).
    // Retained owned destinations for space-mutating chords: after the
    // full preflight plus the successful independent probe, pre-append the
    // planned finite test Spaces and register each for owned-only removal
    // at finish (retained until after the fixture closes). The product
    // receives their exact SIDs through the fixture gate flags, so its
    // numbered selects/sends address appended ordinary positions with the
    // product chords (semantics preserved) while the actuator gate keeps
    // every dispatch off baseline SIDs even if the mapping moves.
    // Post-only legs already created and switched to their single owned
    // Space above and never enter this block.
    if needs_probe {
        leg.prove_return()?;
        let baseline = leg.baseline().clone();
        let first = baseline.native.displays.first().ok_or_else(|| {
            (
                1,
                "fixture-leg: baseline native row has no display; refusing".to_owned(),
            )
        })?;
        starting_sid = Some(first.current);
        let owned_range =
            plan_owned_destinations(&opts.chords, first.spaces.len()).map_err(|e| (2, e))?;
        for _ in owned_range {
            let created = leg.transport_mut().space_create(0).map_err(|e| {
                (
                    1,
                    format!("fixture-leg: owned destination creation refused ({e})"),
                )
            })?;
            // Register before any refusal so teardown removes exactly this
            // owned Space.
            leg.note_owned_space(0, created.sid);
            owned_sids.push(created.sid);
            if let Some(shortfall) = created.mc.shortfall_text("owned destination create") {
                return Err((
                    1,
                    format!("fixture-leg: owned destination creation: {shortfall}"),
                ));
            }
        }
    }
    // Pending product launch BEFORE `open`: wrapper exit is never native
    // success, so the leg holds this residue until the LaunchServices
    // identity (fresh PID plus run ID plus bundle/exe/launch join) binds.
    let run_id = format!(
        "fixture-leg-{}-{}",
        std::process::id(),
        leg.baseline()
            .native
            .displays
            .first()
            .map(|row| row.current)
            .unwrap_or(0)
    );
    std::fs::write(product_dir.join("run-id"), format!("{run_id}\n"))
        .map_err(|e| (1, format!("fixture-leg: product run-id refused ({e})")))?;
    leg.note_pending_launch(PendingLaunch {
        run_dir: product_dir.clone(),
        expected_bundle: crate::BUNDLE_ID.to_owned(),
        what: "product",
    });
    // Product launch through the signed bundle (LaunchServices
    // attribution for the TCC grant; never a direct executable spawn).
    // The leg seconds ride verbatim (always within the product bound by
    // the entry validation above: the exact flag is accepted).
    let mut argv = product_argv(
        opts.seconds,
        opts.preset,
        opts.modifier,
        opts.focus_follows_cursor,
        &product_dir,
        &owned_sids,
        starting_sid,
    );
    // The diagnostic arms need the raw product trace (frame-set fence tokens
    // plus cause/stage records); adapter argv only, never a settings write.
    if burst.is_some() || rapid.is_some() {
        argv.extend(crate::fixture_burst::PRODUCT_TRACE_ARGV.map(str::to_owned));
    }
    if socket_placement.is_some() {
        let input = argv
            .iter()
            .position(|arg| arg == "--input")
            .expect("fixture product argv includes input mode");
        argv[input + 1] = "off".to_owned();
    }
    let store_dir = product_dir.join(ISOLATED_STORE_LEAF);
    match launch_product_ls(
        leg,
        &product_bundle,
        &product_dir,
        &store_dir,
        &argv,
        &run_id,
        opts.hover_probe || burst.is_some() || rapid.is_some(),
    ) {
        Ok(product) => leg.register_product_ls(product)?,
        Err(e) => {
            let _ = leg.resolve_pending_absence("product");
            return Err((1, e));
        }
    }
    if let (Some(placement), Some((windows, _))) = (socket_placement, socket_windows) {
        let mut report = crate::fixture_socket_burst::run(
            leg,
            &fixture,
            &nonce,
            &placement,
            &product_dir.join("stderr.log"),
            windows,
            burst_presentation.as_ref(),
        )?;
        if let Some(presentation) = burst_presentation {
            report["shell_presentation"] = presentation;
        }
        return Ok(LegReports {
            chords: vec![report],
            hover_probe: None,
            owned_space: None,
            corrupt_store: None,
        });
    }
    // One admission covering the widest chord scope, one driver bind
    // (single bind-time signature verification), then the repeated posts,
    // one chord per owned window in order.
    let widest = opts
        .chords
        .iter()
        .find(|chord| required_scope(chord) == Some(AdmissionScope::SpaceMutating));
    // Rapid arms admit through their first actual appended-ordinal chord
    // (space-mutating), proved by the staging away/return above; the
    // controller alias itself never reaches the post resolver.
    let admission_chord: Option<String> = widest.cloned().or_else(|| {
        rapid_setup
            .as_ref()
            .map(|setup| setup.first_chord().to_owned())
    });
    let admission = leg.admit(parsed.pid, admission_chord.as_deref())?;
    let live = crate::fixture_post::LiveTransport;
    let driver = crate::fixture_post::FixtureDriver::bind(
        &live,
        &announcement,
        &nonce,
        &opts.signer,
        admission,
    )?;
    // Operator settle (harness only): hold before the first chord and again
    // after the last, so an operator can drive extra owned fixture windows
    // and read native frames while the product runs. Zero when unset.
    let settle = settle_ms(opts.seconds).map_err(|e| (2, e))?;
    if settle > 0 {
        settle_hold(settle)?;
    }
    // Rapid safety gate, the all-desktops counterpart of the post-only
    // gate below: the exact joined window's fresh membership must still
    // cover all five staged owned SIDs immediately before the rapid run
    // focuses/posts. Position-1/current confirmation is NOT duplicated
    // here: the pin inside the driver's down commit path re-checks the
    // exact staged current (rejoined by UUID) immediately before each
    // down. Any membership drift refuses without posting (teardown
    // restores/removes).
    if let Some(setup) = rapid_setup.as_mut() {
        let wid = joined.first().map(|(_, wid)| *wid);
        let placement = match wid {
            Some(wid) => {
                match crate::fixture_owned_space::await_window_covering_owned_spaces(
                    wid,
                    setup.sids(),
                ) {
                    Ok(observed) => {
                        setup.note_membership(wid, &observed);
                        None
                    }
                    Err(PlacementWait::Interrupted) => {
                        return Err((
                            1,
                            "fixture-leg: interrupted (SIGINT/SIGTERM latched); restoring"
                                .to_owned(),
                        ));
                    }
                    Err(PlacementWait::Drift(observed)) => Some(observed),
                }
            }
            None => Some(Vec::new()),
        };
        if placement.is_some() {
            let evidence = setup.first_evidence();
            return Err((
                1,
                post_only_placement_refusal(
                    &evidence,
                    &placement.unwrap_or_default(),
                    "rapid all-desktops placement drifted before the sequence (membership no longer covers the owned SIDs); refusing without posting",
                    None,
                )
                .to_string(),
            ));
        }
    }
    // Post-only safety gate: the owned Space must still be current and every
    // joined window still readable on it immediately before any chord posts.
    // Any drift refuses without posting (teardown restores/removes). Rapid
    // arms ran the covering gate above instead.
    if let Some(evidence) = &owned_space
        && rapid_setup.is_none()
    {
        let current_owned_space = leg
            .transport_mut()
            .space_snapshot()
            .map(|topology| {
                topology
                    .displays
                    .first()
                    .is_some_and(|row| row.current == evidence.sid())
            })
            .unwrap_or(false);
        let placement = match await_joined_on_owned_space(&joined, evidence.sid()) {
            Ok(()) => None,
            Err(PlacementWait::Interrupted) => {
                return Err((
                    1,
                    "fixture-leg: interrupted (SIGINT/SIGTERM latched); restoring".to_owned(),
                ));
            }
            Err(PlacementWait::Drift(observed)) => Some(observed),
        };
        if !current_owned_space || placement.is_some() {
            let observed = placement.unwrap_or_default();
            return Err((
                1,
                post_only_placement_refusal(
                    evidence,
                    &observed,
                    "post-only owned-Space placement drifted before the chord posts; refusing without posting",
                    Some(current_owned_space),
                )
                .to_string(),
            ));
        }
    }
    // One-send arm: exactly one Compatible send-follow post after the same
    // kind of fresh recheck, then the product's own drain evidence is read
    // from its stderr log (never inferred from a wrapper exit).
    if let Some(arm) = one_send {
        let report = run_one_send_arm(leg, &driver, &joined, &arm, &product_dir, opts.modifier)?;
        return Ok(LegReports {
            chords: vec![report],
            hover_probe: None,
            owned_space: None,
            corrupt_store: None,
        });
    }
    if let Some((source, destination)) = pager_destination {
        let report =
            crate::fixture_pager::run(leg, source, destination, &product_dir.join("stderr.log"))?;
        return Ok(LegReports {
            chords: vec![report],
            hover_probe: None,
            owned_space: owned_space.map(|evidence| evidence.evidence()),
            corrupt_store: None,
        });
    }
    // Rapid workspace sequences: one focus, observed first issue, then
    // back-to-back guarded follow-ups; the arm classifies the trace
    // against the independent final-current readback and refuses any
    // non-matching outcome with its evidence retained.
    if let Some(setup) = rapid_setup {
        let mut report =
            crate::fixture_rapid::run(leg, &driver, &setup, &joined, &product_dir, opts.modifier)?;
        if let Some(presentation) = burst_presentation {
            report["shell_presentation"] = presentation;
        }
        return Ok(LegReports {
            chords: vec![report],
            hover_probe: None,
            owned_space: owned_space.map(|evidence| evidence.evidence()),
            corrupt_store: None,
        });
    }
    // Diagnostic frame burst: six owned windows, two bounded directional
    // series (moves, or guarded focus with one typed pre-edge reselection),
    // independent title-free CG readback, raw trace offsets in the report.
    // Any refusal inside the arm stops without retry; the leg teardown still
    // owns the Space, windows, product stop and source restore.
    if let Some((kind, windows, actions)) = frame_burst {
        let mut report = crate::fixture_burst::run(
            kind,
            &driver,
            parsed.pid,
            &joined,
            &product_dir,
            opts.modifier,
            windows,
            actions,
        )?;
        if let Some(presentation) = burst_presentation {
            report["shell_presentation"] = presentation;
        }
        return Ok(LegReports {
            chords: vec![report],
            hover_probe: None,
            owned_space: owned_space.map(|evidence| evidence.evidence()),
            corrupt_store: None,
        });
    }
    let mut reports = Vec::new();
    for (chord, (caller, wid)) in opts.chords.iter().zip(joined.iter()) {
        if crate::space_drag_diag_live::diag_interrupted() {
            return Err((
                1,
                "fixture-leg: interrupted (SIGINT/SIGTERM latched); restoring".to_owned(),
            ));
        }
        // Each chord is driven to its OWN window: focus it through the
        // fixture's own socket first (the post path refuses a target that is
        // not the app's selected window), then post.
        driver.focus(caller, *wid)?;
        // Harness pacing, not product policy: a newly frontmost fixture
        // must be attested by the input owner's bounded cadence before
        // its owned chord can dispatch. This settle polls the interrupt
        // latch; it does not supply or override focus to the command.
        settle_hold(FOCUS_SETTLE_MS)?;
        let report: serde_json::Value = if chord == MAXIMIZE_TOGGLE_CHORD {
            crate::fixture_maximize::run(&driver, parsed.pid, *wid, caller, chord, opts.modifier)?
        } else if chord == FLOAT_PLACEMENT_CHORD {
            let sibling = joined
                .iter()
                .find(|(_, other)| other != wid)
                .expect("second fixture window");
            crate::fixture_float::run(
                &driver,
                parsed.pid,
                (caller, *wid),
                sibling.1,
                opts.modifier,
                &product_dir.join("stderr.log"),
            )?
        } else {
            serde_json::from_str(&driver.post(caller, *wid, chord, opts.modifier)?)
                .map_err(|e| (1, e.to_string()))?
        };
        reports.push(report);
    }
    if settle > 0 {
        settle_hold(settle)?;
    }
    // Opt-in native hover proof, after every chord and the final operator
    // settle so its own bounded pointer/focus sequence is the last effect
    // before teardown. Any failure keeps the completed chord audits in the
    // refusal envelope (a layout mismatch names the observed geometry).
    let hover_probe = if opts.hover_probe {
        match crate::fixture_hover::run(
            &driver,
            parsed.pid,
            &joined,
            opts.modifier,
            &product_dir.join("stderr.log"),
        ) {
            Ok(value) => Some(value),
            Err((code, error)) => {
                return Err((
                    code,
                    serde_json::json!({
                        "stage": "hover-probe",
                        "error": error,
                        "chords": reports,
                        "hover_probe": {"outcome": "refused"},
                    })
                    .to_string(),
                ));
            }
        }
    } else {
        None
    };
    let corrupt_store = if opts.corrupt_intent_store {
        Some(crate::fixture_corrupt_store::capture(&product_dir)?)
    } else {
        None
    };
    Ok(LegReports {
        chords: reports,
        hover_probe,
        owned_space: owned_space.map(|evidence| evidence.evidence()),
        corrupt_store,
    })
}

/// Spawn and bind the exact native identities to this leg before a caller
/// can perform any additional placement or input effect.
#[cfg(target_os = "macos")]
pub(crate) fn spawn_join_owned_windows(
    leg: &mut LiveLeg<LiveLegTransport>,
    pid: u32,
    socket: &str,
    nonce: &str,
    callers: &[String],
) -> Result<Vec<(String, u32)>, String> {
    spawn_owned_windows(socket, nonce, callers)?;
    let joined = join_fixture_windows(pid, socket, nonce, callers)?;
    for (caller, wid) in &joined {
        leg.note_owned_window(caller, pid, *wid);
    }
    Ok(joined)
}

/// Spawn the leg's caller windows through the owned control socket. The
/// reply must carry a passing entry per caller; anything else refuses
/// before any join or post.
#[cfg(target_os = "macos")]
pub(crate) fn spawn_owned_windows(
    socket: &str,
    nonce: &str,
    callers: &[String],
) -> Result<(), String> {
    let ids: Vec<&str> = callers.iter().map(String::as_str).collect();
    let reply = crate::fixture_post::send_fixture_spawn(socket, nonce, &ids)
        .map_err(|e| format!("fixture-leg: window spawn refused ({e})"))?;
    let windows = reply
        .get("result")
        .and_then(|result| result.get("windows"))
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "fixture-leg: spawn reply lacks window results".to_owned())?;
    for caller in callers {
        let ok = windows.iter().any(|entry| {
            entry.get("id").and_then(serde_json::Value::as_str) == Some(caller.as_str())
                && entry.get("ok").and_then(serde_json::Value::as_bool) == Some(true)
        });
        if !ok {
            return Err(format!(
                "fixture-leg: server refused to spawn caller window {caller}"
            ));
        }
    }
    Ok(())
}

/// Join every caller to its live native window ID through AX identity.
/// The fixture bundle is AX-trusted (`preflight-app` proves it), so the
/// join is: announced fixture PID -> its own `AXWindows` -> the
/// server-controlled title parsed for caller+run tag -> AX window id,
/// corroborated by a fresh title-free CG (pid, wid) entry. CG titles need
/// Screen Recording, which this leg never uses, and neither a title nor a
/// PID is trusted alone: the AX application element scopes the read to the
/// announced fixture process, and the CG basic join proves the same wid is
/// a live window of that PID. Unjoined callers refuse before any post;
/// pre-existing foreign windows never match (caller/run-tag join).
#[cfg(target_os = "macos")]
pub(crate) fn join_fixture_windows(
    pid: u32,
    socket: &str,
    nonce: &str,
    callers: &[String],
) -> Result<Vec<(String, u32)>, String> {
    let app = crate::ffi::AxElement::application(pid as i32)
        .ok_or_else(|| format!("fixture-leg: no AX application element for pid {pid}"))?;
    let elements = app
        .windows()
        .map_err(|code| format!("fixture-leg: AXWindows unreadable for pid {pid} ({code})"))?;
    let cg = crate::ffi::cg_window_list_basic()
        .map_err(|e| format!("fixture-leg: CG snapshot unreadable ({e})"))?;
    let mut joined = Vec::new();
    for caller in callers {
        let snapshot = crate::fixture_post::socket_snapshot_for(socket, nonce, caller)
            .map_err(|e| format!("fixture-leg: caller {caller} snapshot refused ({e})"))?;
        let mut wid = None;
        for element in &elements {
            let Ok(Some(title)) = crate::ffi::ax_window_title(element) else {
                continue;
            };
            let Ok((native_caller, native_tag)) = crate::fixture_post::parse_fixture_title(&title)
            else {
                continue;
            };
            if native_caller != *caller || native_tag != snapshot.run_tag {
                continue;
            }
            let Some(window) = crate::ffi::ax_window_id(element) else {
                continue;
            };
            // Independent corroboration: the same window id must be a live
            // CG window owned by the announced fixture PID.
            if !cg
                .iter()
                .any(|entry| entry.pid == pid && entry.wid == window)
            {
                continue;
            }
            wid = Some(window);
            break;
        }
        match wid {
            Some(wid) => joined.push((caller.clone(), wid)),
            None => {
                return Err(format!(
                    "fixture-leg: caller {caller} has no live AX window join; refusing"
                ));
            }
        }
    }
    Ok(joined)
}

/// Read the run nonce from the owned announcement file (the only nonce
/// source; never logged).
#[cfg(target_os = "macos")]
pub(crate) fn read_run_nonce(run_dir: &std::path::Path) -> Result<String, String> {
    let path = run_dir.join("announcement.json");
    let raw = std::fs::read_to_string(&path)
        .map_err(|e| format!("fixture-leg: announcement file unreadable ({e})"))?;
    let value: serde_json::Value = serde_json::from_str(raw.trim())
        .map_err(|_| "fixture-leg: announcement is not JSON".to_owned())?;
    match value.get("nonce").and_then(serde_json::Value::as_str) {
        Some(nonce) if nonce.len() == 64 && nonce.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Ok(nonce.to_owned())
        }
        _ => Err("fixture-leg: announcement nonce malformed".to_owned()),
    }
}

#[cfg(test)]
#[path = "fixture_leg_tests.rs"]
mod tests;
