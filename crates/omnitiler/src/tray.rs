use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tiler_broker::planner_service::{
    INTERFACE as PLANNER_INTERFACE, OBJECT as PLANNER_OBJECT, SERVICE as PLANNER_SERVICE,
};
use tiler_broker::world_broker::BROKER_VERSION;
use tiler_broker::world_service::QUEUE_METHOD;
use tiler_core::app_menu::{
    AppMenuInput, AppMenuOutput, AppMenuRowKind, AppMenuWorkspace, AppMenuWorkspaceTarget,
    app_menu_rows,
};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, StructureBuilder, Type, Value};

use crate::tray_endpoint::{
    Roster, TrayState, emit_tray_diag, lock_tray_state, menu_projected_line, status_projected_line,
};

pub const STATUS_NOTIFIER_ITEM_OBJECT: &str = "/StatusNotifierItem";
/// Legacy shared menu path. No longer served: the menu lives at the
/// connection-incarnation path from [`menu_object_path_for`], because the
/// well-known SNI service name is reused across restarts while `DbusMenu`
/// object paths are not owned. Kept only as the literal old address tests
/// assert stays uncallable.
pub const MENU_OBJECT: &str = "/Menu";

/// DBusMenu object path for one bus-connection incarnation: the unique
/// connection name hex-encoded injectively after a fixed prefix. Unique
/// names are never reused by the daemon, so a stale complete menu address
/// from a previous incarnation is uncallable after restart. No clock,
/// randomness, or disk state is involved.
#[must_use]
pub fn menu_object_path_for(unique_name: &str) -> String {
    let mut path = String::with_capacity(6 + unique_name.len() * 2);
    path.push_str("/Menu_");
    for byte in unique_name.bytes() {
        path.push_str(&format!("{byte:02x}"));
    }
    path
}

/// Deterministic menu path for unit-constructed projections (tests and
/// endpoints without a serving connection).
#[must_use]
pub(crate) fn unit_menu_path() -> String {
    menu_object_path_for(":unit")
}
pub const ICON_NAME: &str = "omnitiler";
pub const ICON_PIXMAP_WIDTH: i32 = 32;
pub const ICON_PIXMAP_HEIGHT: i32 = 32;
pub const TOOLTIP_TITLE: &str = "OmniTiler";
const STATUS_NOTIFIER_ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
const DBUS_PROPERTIES_INTERFACE: &str = "org.freedesktop.DBus.Properties";
const DBUS_MENU_INTERFACE: &str = "com.canonical.dbusmenu";
const NEW_STATUS_SIGNAL: &str = "NewStatus";
const NEW_OVERLAY_ICON_SIGNAL: &str = "NewOverlayIcon";
const PROPERTIES_CHANGED_SIGNAL: &str = "PropertiesChanged";
const LAYOUT_UPDATED_SIGNAL: &str = "LayoutUpdated";
const SETTINGS_EXECUTABLE: Option<&str> = option_env!("OMNITILER_KCMSHELL6");
const SETTINGS_MODULE: &str = "kwin/effects/configs/omnitiler-active-border_config";

#[derive(Debug)]
enum SettingsLaunchError {
    Check(io::Error),
    Spawn(io::Error),
}

#[derive(Debug, PartialEq, Eq)]
enum SettingsLaunchOutcome {
    AlreadyOpen,
    Launched,
}

fn settings_outcome_line(outcome: &str) -> String {
    format!(
        "omnitiler:route-diag component=tray-endpoint stage=settings event=open outcome={outcome}"
    )
}

fn launch_settings_if_idle<Process, Status, Check, Launch>(
    process: &mut Option<Process>,
    mut check: Check,
    launch: Launch,
) -> Result<SettingsLaunchOutcome, SettingsLaunchError>
where
    Check: FnMut(&mut Process) -> io::Result<Option<Status>>,
    Launch: FnOnce() -> io::Result<Process>,
{
    if let Some(child) = process.as_mut() {
        if check(child).map_err(SettingsLaunchError::Check)?.is_none() {
            return Ok(SettingsLaunchOutcome::AlreadyOpen);
        }
        *process = None;
    }

    *process = Some(launch().map_err(SettingsLaunchError::Spawn)?);
    Ok(SettingsLaunchOutcome::Launched)
}

/// Baked absolute launcher path, if configured. Shared by command
/// construction and the menu availability check so the latter builds
/// no `Command` just to test availability.
fn absolute_executable(executable: Option<&str>) -> Option<&str> {
    executable.filter(|path| std::path::Path::new(path).is_absolute())
}

fn settings_command_for(executable: Option<&str>) -> Option<Command> {
    let executable = absolute_executable(executable)?;
    let mut command = Command::new(executable);
    command.arg(SETTINGS_MODULE);
    Some(command)
}

/// Persisted new-workspace default: `kwinrc [Script-omnitiler-kwin]
/// defaultTiled`, default true. Written through KConfig-compatible
/// `kwriteconfig6` (host Plasma runtime tool, no new dependency) and applied
/// via the existing KWin `org.kde.KWin /KWin reconfigure` route. KWin
/// declares `reconfigure` as `Q_NOREPLY void` (`src/dbusinterface.h`), so the
/// tray sends it with the D-Bus `NoReplyExpected` flag and never waits for a
/// reply: `sent-unconfirmed` means the send succeeded, not that KWin applied
/// it. KWin publishes the actual default on the next snapshot after
/// `configChanged`.
pub const KWINRC_GROUP: &str = "Script-omnitiler-kwin";
pub const DEFAULT_TILED_KEY: &str = "defaultTiled";
pub const KWRITECONFIG_EXECUTABLE: &str = "kwriteconfig6";
/// Nix-baked absolute `kwriteconfig6` for immutable packaging. `None` in dev,
/// where the `PATH` fallback above is used.
const KWRITECONFIG_BAKED: Option<&str> = option_env!("OMNITILER_KWRITECONFIG6");
pub const KWIN_RECONFIGURE_SERVICE: &str = "org.kde.KWin";
pub const KWIN_RECONFIGURE_PATH: &str = "/KWin";
pub const KWIN_RECONFIGURE_IFACE: &str = "org.kde.KWin";
pub const KWIN_RECONFIGURE_METHOD: &str = "reconfigure";

/// DBusMenu item ids. Status (2) and Settings (1) retain their existing ids;
/// id 4 retired with the removed new-workspace heading row. The
/// new-workspaces submenu parent is `MENU_ID_DEFAULT` (5); its
/// `Tiled`/`Floating` children are `MENU_ID_DEFAULT_TILED` (10) and
/// `MENU_ID_DEFAULT_FLOATING` (11), all below the dynamic range.
pub const MENU_ID_SETTINGS: i32 = 1;
pub const MENU_ID_STATUS: i32 = 2;
pub const MENU_ID_TILE_TOGGLE: i32 = 3;
pub const MENU_ID_DEFAULT: i32 = 5;
pub const MENU_ID_CONFLICT: i32 = 7;
pub const MENU_ID_DEFAULT_TILED: i32 = 10;
pub const MENU_ID_DEFAULT_FLOATING: i32 = 11;
pub const CONFLICT_LABEL: &str = "Conflicting KDE settings...";
#[cfg(test)]
const MENU_ID_SEPARATOR_CURRENT: i32 = 8;
#[cfg(test)]
const MENU_ID_SEPARATOR_SETTINGS: i32 = 9;
/// First dynamic menu id. Static rows keep ids 0-7 (and retired 8/9 stay
/// unused); headings, separators, and workspace rows allocate from here.
pub const FIRST_DYNAMIC_MENU_ID: i32 = 100;
/// Idiomatic KDE/Freedesktop warning overlay for the SNI `OverlayIconName`
/// while the `[Windows]` edge settings conflict. Empty otherwise.
pub const OVERLAY_ICON_WARNING: &str = "dialog-warning";

/// One captured workspace selection resolved from the current render:
/// rendered-world generation/revision plus the exact output/workspace
/// pair. Logical ids only; native ids never cross.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceSelectRequest {
    pub generation: String,
    pub revision: String,
    pub out: String,
    pub ws: String,
}

/// One captured explicit tiling toggle for the menu-current workspace:
/// broker generation plus the exact output/workspace pair. Resolved
/// from the same fresh snapshot the menu rendered, never from adapter
/// live state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WorkspaceToggleRequest {
    pub generation: String,
    pub out: String,
    pub ws: String,
}

const WORKSPACE_SELECT_CLIENT: &str = "omnitiler-kde-tray";

#[derive(Serialize)]
struct WorkspaceSelectEnvelope<'a> {
    v: u32,
    #[serde(rename = "gen")]
    generation: &'a str,
    client: &'a str,
    #[serde(rename = "clientCmd")]
    client_cmd: &'a str,
    command: WorkspaceSelectCommand<'a>,
    #[serde(rename = "rendererInput")]
    renderer_input: RendererInputProof<'a>,
}

#[derive(Serialize)]
struct WorkspaceSelectCommand<'a> {
    op: &'static str,
    out: &'a str,
    ws: &'a str,
}

/// Proofless queue envelope for the explicit toggle: the planner
/// decodes `toggle-workspace-tiling` with explicit `out`/`ws` and
/// needs no renderer-input proof for it.
#[derive(Serialize)]
struct WorkspaceToggleEnvelope<'a> {
    v: u32,
    #[serde(rename = "gen")]
    generation: &'a str,
    client: &'a str,
    #[serde(rename = "clientCmd")]
    client_cmd: &'a str,
    command: WorkspaceSelectCommand<'a>,
}

#[derive(Serialize)]
struct RendererInputProof<'a> {
    rev: &'a str,
    target: WorkspaceSelectTarget<'a>,
}

#[derive(Serialize)]
struct WorkspaceSelectTarget<'a> {
    kind: &'static str,
    out: &'a str,
    ws: &'a str,
}

fn select_outcome_line(outcome: &str) -> String {
    format!(
        "omnitiler:route-diag component=tray-endpoint stage=select event=invoke outcome={outcome}"
    )
}

/// Admit a planner reply only for the bound generation with a
/// `queued` or `duplicate` outcome; anything else (including
/// `superseded`, `rejected`, or a foreign generation) refuses.
fn workspace_select_reply_accepted(reply: &str, generation: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(reply) else {
        return false;
    };
    value.get("gen").and_then(|value| value.as_str()) == Some(generation)
        && matches!(
            value.get("outcome").and_then(|outcome| outcome.as_str()),
            Some("queued" | "duplicate")
        )
}

fn workspace_select_reply_outcome(reply: &str) -> &'static str {
    match serde_json::from_str::<serde_json::Value>(reply)
        .ok()
        .and_then(|value| {
            value
                .get("outcome")
                .and_then(|outcome| outcome.as_str())
                .map(ToOwned::to_owned)
        })
        .as_deref()
    {
        Some("duplicate") => "duplicate",
        _ => "queued",
    }
}

async fn send_queue_command(connection: &zbus::Connection, envelope: &str) -> zbus::Result<String> {
    let reply = connection
        .call_method(
            Some(PLANNER_SERVICE),
            PLANNER_OBJECT,
            Some(PLANNER_INTERFACE),
            QUEUE_METHOD,
            &(envelope,),
        )
        .await?;
    reply.body().deserialize::<String>()
}

fn toggle_outcome_line(outcome: &str) -> String {
    format!(
        "omnitiler:route-diag component=tray-endpoint stage=toggle event=invoke outcome={outcome}"
    )
}

/// Conflict transition record: once per change on success, silent otherwise.
fn conflict_projected_line(conflict: bool) -> String {
    format!(
        "omnitiler:route-diag component=tray-endpoint stage=projection event=projected outcome=conflict-updated conflict={conflict}"
    )
}

fn default_outcome_line(stage: &str, outcome: &str, default_tiled: bool) -> String {
    format!(
        "omnitiler:route-diag component=tray-endpoint stage={stage} event=persist outcome={outcome} defaultTiled={default_tiled}"
    )
}

/// KConfig-compatible `kwriteconfig6` argv for the persisted default. Returns
/// the full argv (including executable) for call-shape tests; the caller
/// spawns it.
fn kwriteconfig_argv(default_tiled: bool) -> Vec<String> {
    kwriteconfig_argv_for(kwriteconfig_executable(), default_tiled)
}

/// Nix-baked absolute writer when available, otherwise the dev `PATH`
/// `kwriteconfig6`. A relative baked value is rejected to the fallback so a
/// hostile `PATH`-relative build env cannot redirect the write.
fn kwriteconfig_executable() -> &'static str {
    KWRITECONFIG_BAKED
        .filter(|path| std::path::Path::new(path).is_absolute())
        .unwrap_or(KWRITECONFIG_EXECUTABLE)
}

fn kwriteconfig_argv_for(executable: &str, default_tiled: bool) -> Vec<String> {
    vec![
        executable.to_owned(),
        "--file".to_owned(),
        "kwinrc".to_owned(),
        "--group".to_owned(),
        KWINRC_GROUP.to_owned(),
        "--key".to_owned(),
        DEFAULT_TILED_KEY.to_owned(),
        if default_tiled { "true" } else { "false" }.to_owned(),
    ]
}

/// Build the no-reply KWin reconfigure message: `Q_NOREPLY void reconfigure`
/// (`src/dbusinterface.h`) never sends a reply, so zbus 5.19
/// `blocking::Connection::call_method` (which registers a pending call and
/// waits) would hang until the bus times out. The `NoReplyExpected` flag
/// sends fire-and-forget via `Connection::send` and returns after the send.
fn reconfigure_noreply_message() -> zbus::Result<zbus::message::Message> {
    zbus::message::Message::method_call(KWIN_RECONFIGURE_PATH, KWIN_RECONFIGURE_METHOD)?
        .destination(KWIN_RECONFIGURE_SERVICE)?
        .interface(KWIN_RECONFIGURE_IFACE)?
        .with_flags(zbus::message::Flags::NoReplyExpected)?
        .build(&())
}

/// Real default persistence: `kwriteconfig6` write, then KWin reconfigure
/// no-reply send. Returns the write outcome and the reconfigure send outcome
/// separately so the caller logs `sent-unconfirmed` (send succeeded, not
/// applied proof) distinctly from failure. Application is confirmed only by
/// the next KWin snapshot after `configChanged`.
fn persist_default_tiled(
    default_tiled: bool,
) -> (Result<(), &'static str>, Result<(), &'static str>) {
    let argv = kwriteconfig_argv(default_tiled);
    let write = std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .status()
        .map(|status| {
            if status.success() {
                Ok(())
            } else {
                Err("write-failed")
            }
        })
        .unwrap_or(Err("write-failed"));
    if write.is_err() {
        return (write, Err("reconfigure-skipped"));
    }
    let reconfigure = zbus::blocking::Connection::session()
        .map_err(|_| "reconfigure-failed")
        .and_then(|connection| {
            reconfigure_noreply_message()
                .map_err(|_| "reconfigure-failed")
                .and_then(|message| connection.send(&message).map_err(|_| "reconfigure-failed"))
        });
    (Ok(()), reconfigure)
}

/// Committed 32x32 logo raster: straight-alpha RGBA, top-down
/// (`scripts/generate-icon.mjs`).
const LOGO_RGBA_32: &[u8] = include_bytes!("../../../assets/icons/omnitiler-32.rgba");
const _: () =
    assert!(LOGO_RGBA_32.len() == ICON_PIXMAP_WIDTH as usize * ICON_PIXMAP_HEIGHT as usize * 4);

/// Reorder straight-alpha RGBA pixels to the SNI `IconPixmap` wire
/// format: ARGB32 in network byte order (StatusNotifierItem spec,
/// "Icon pixmap"), so alpha moves from last byte to first untouched.
/// The KDE Plasma consumer (`statusnotifieritemsource.cpp`) word-swaps
/// via `ntohl` and wraps `QImage::Format_ARGB32` (not premultiplied),
/// so straight alpha is carried as-is: never premultiply.
fn rgba_to_sni_argb(rgba: &[u8]) -> Vec<u8> {
    let pixels = rgba.as_chunks::<4>().0;
    let mut argb = Vec::with_capacity(pixels.len() * 4);
    for pixel in pixels {
        argb.extend_from_slice(&[pixel[3], pixel[0], pixel[1], pixel[2]]);
    }
    argb
}

pub fn icon_pixmap_bytes() -> Vec<u8> {
    rgba_to_sni_argb(LOGO_RGBA_32)
}

pub fn icon_pixmap() -> Vec<(i32, i32, Vec<u8>)> {
    vec![(ICON_PIXMAP_WIDTH, ICON_PIXMAP_HEIGHT, icon_pixmap_bytes())]
}

fn owned_tooltip(label: &str) -> OwnedValue {
    StructureBuilder::new()
        .add_field(ICON_NAME)
        .add_field(icon_pixmap())
        .add_field(TOOLTIP_TITLE)
        .add_field(label)
        .build()
        .expect("tooltip is representable on D-Bus")
        .try_into()
        .expect("tooltip value is owned")
}

fn menu_status(status: &str) -> &'static str {
    if status == "NeedsAttention" {
        "notice"
    } else {
        "normal"
    }
}

/// Row P: bounded emission deadline. zbus 5.19 `emit_signal` has no timeout
/// (`method_timeout` defaults to `None`), so the four-signal block below runs
/// under this single deadline on the project async-io reactor (the same
/// executor `zbus::block_on` drives). On expiry the block future is dropped,
/// the notification lock releases, and the status stays unremembered.
pub(crate) const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(2);

async fn with_emit_deadline<T>(
    timeout: Duration,
    send: impl Future<Output = zbus::Result<T>>,
) -> zbus::Result<T> {
    use std::pin::pin;
    use std::task::Poll;
    let mut send = pin!(send);
    let mut timer = pin!(async_io::Timer::after(timeout));
    // Prefer the signal block when both are ready on the same poll; a timer
    // win drops `send` (cancelling the hung emit) via the returned `None`.
    std::future::poll_fn(|cx| {
        if let Poll::Ready(value) = send.as_mut().poll(cx) {
            return Poll::Ready(Some(value));
        }
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        Poll::Pending
    })
    .await
    .unwrap_or(Err(zbus::Error::Failure(
        "tray notification timed out".to_owned(),
    )))
}

/// Row Q: lock a poisoned `Option` cache, recovering at the boundary
/// instead of panicking. Recovery discards the cached value (forcing one
/// fresh re-emission or spawn) rather than trusting it.
fn lock_poisoned_option<T>(mutex: &Mutex<Option<T>>) -> std::sync::MutexGuard<'_, Option<T>> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poison) => {
            let mut guard = poison.into_inner();
            *guard = None;
            mutex.clear_poison();
            guard
        }
    }
}

/// Identity of one rendered tray snapshot for dynamic menu-row id
/// allocation: outer publisher generation/revision plus the rendered
/// roster generation/revision (`""` when no roster is published).
type SnapshotMenuKey = (String, String, String, String);

/// Menu fingerprint: scope, current output, tiled, default, and the
/// full roster. Any roster-only change (active workspace, occupancy,
/// output order) or output-only change changes the fingerprint and
/// drives `LayoutUpdated`.
type MenuFingerprint = (String, String, bool, bool, Option<Roster>);

/// Retained render identity of one dynamic menu row. The allocator
/// prunes entries when the snapshot key changes and never recycles an
/// id for a different target within one incarnation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum DynRowKey {
    Workspace {
        output_key: String,
        workspace_id: String,
    },
    Heading {
        index: usize,
    },
    Separator {
        position: usize,
    },
}

#[derive(Debug)]
struct DynRowIds {
    snapshot_key: Option<SnapshotMenuKey>,
    next: i64,
    by_key: HashMap<DynRowKey, i32>,
}

/// Allocate (or reuse within the same rendered snapshot) the dynamic
/// menu id for one retained row identity, under the caller's allocator
/// guard. A snapshot-key change prunes every retained identity; the
/// counter only moves forward. At `i32` exhaustion a new identity
/// gets `None` (the caller omits that dynamic row; static rows still
/// render and stale clicks refuse) instead of wrapping into reuse
/// for a different target. Already-assigned ids remain reusable
/// within their snapshot.
fn alloc_dyn_row_id(
    rows: &mut DynRowIds,
    snapshot_key: &SnapshotMenuKey,
    key: DynRowKey,
) -> Option<i32> {
    if rows.snapshot_key.as_ref() != Some(snapshot_key) {
        rows.by_key.clear();
        rows.snapshot_key = Some(snapshot_key.clone());
    }
    if let Some(id) = rows.by_key.get(&key) {
        return Some(*id);
    }
    let next = rows.next;
    if next > i32::MAX as i64 {
        return None;
    }
    rows.next = next.saturating_add(1);
    let id = next as i32;
    rows.by_key.insert(key, id);
    Some(id)
}

#[derive(Clone, Debug)]
pub struct TrayProjection {
    state: Arc<Mutex<TrayState>>,
    started: Instant,
    last_status: Arc<Mutex<Option<String>>>,
    last_menu: Arc<Mutex<Option<MenuFingerprint>>>,
    conflict: Arc<AtomicBool>,
    last_conflict: Arc<Mutex<Option<bool>>>,
    notification_lock: Arc<async_lock::Mutex<()>>,
    menu_revision: Arc<AtomicU32>,
    settings_process: Arc<Mutex<Option<Child>>>,
    menu_path: String,
    dyn_rows: Arc<Mutex<DynRowIds>>,
    queue_counter: Arc<AtomicU64>,
}

impl TrayProjection {
    #[cfg(test)]
    pub(crate) fn new(state: Arc<Mutex<TrayState>>, started: Instant) -> Self {
        Self::with_last_status(state, started, Arc::new(Mutex::new(None)))
    }

    #[cfg(test)]
    pub(crate) fn with_last_status(
        state: Arc<Mutex<TrayState>>,
        started: Instant,
        last_status: Arc<Mutex<Option<String>>>,
    ) -> Self {
        Self::with_menu_path(state, started, last_status, unit_menu_path())
    }

    pub(crate) fn with_menu_path(
        state: Arc<Mutex<TrayState>>,
        started: Instant,
        last_status: Arc<Mutex<Option<String>>>,
        menu_path: String,
    ) -> Self {
        Self {
            state,
            started,
            last_status,
            last_menu: Arc::new(Mutex::new(None)),
            conflict: Arc::new(AtomicBool::new(false)),
            // Clean startup already agrees with no-warning: a first
            // `Some(false)` stays silent, while an initial `true` logs once.
            last_conflict: Arc::new(Mutex::new(Some(false))),
            notification_lock: Arc::new(async_lock::Mutex::new(())),
            menu_revision: Arc::new(AtomicU32::new(0)),
            settings_process: Arc::new(Mutex::new(None)),
            menu_path,
            dyn_rows: Arc::new(Mutex::new(DynRowIds {
                snapshot_key: None,
                next: FIRST_DYNAMIC_MENU_ID as i64,
                by_key: HashMap::new(),
            })),
            queue_counter: Arc::new(AtomicU64::new(0)),
        }
    }

    /// This incarnation's DBusMenu object path, exposed through the SNI
    /// `Menu` property and served with every menu call and signal.
    pub fn menu_path(&self) -> &str {
        &self.menu_path
    }

    /// Lock the dynamic-id allocator, recovering a poisoned mutex by
    /// dropping retained ids while keeping the monotonic counter, so
    /// no id is ever recycled for a different target. Callers hold this
    /// guard across one whole render (view capture plus every id
    /// assignment for that view) and drop it before any bus I/O.
    /// Lock order is allocator-then-state (`view` clone); no path
    /// takes them in the reverse order.
    fn lock_dyn_rows(&self) -> std::sync::MutexGuard<'_, DynRowIds> {
        self.dyn_rows.lock().unwrap_or_else(|poisoned| {
            let mut recovered = poisoned.into_inner();
            recovered.by_key.clear();
            recovered.snapshot_key = None;
            recovered
        })
    }

    /// Latest `[Windows]` conflict from the caller. Pure store; emission and
    /// logging stay change-driven in `emit_guarded`.
    pub fn set_conflict(&self, conflict: bool) {
        self.conflict.store(conflict, Ordering::Relaxed);
    }

    pub(crate) fn launch_settings(&self) -> zbus::fdo::Result<()> {
        self.launch_settings_with(SETTINGS_EXECUTABLE, emit_tray_diag)
    }

    fn launch_settings_with(
        &self,
        executable: Option<&str>,
        diag: impl FnOnce(&str),
    ) -> zbus::fdo::Result<()> {
        let mut settings = match settings_command_for(executable) {
            Some(command) => command,
            None => {
                diag(&settings_outcome_line("unavailable"));
                return Err(zbus::fdo::Error::Failed(
                    "Settings launcher is unavailable: baked absolute kcmshell6 path is missing"
                        .to_owned(),
                ));
            }
        };
        let result = {
            let mut process = self.lock_settings_process();
            launch_settings_if_idle(&mut process, |child| child.try_wait(), || settings.spawn())
        };
        match result {
            Ok(SettingsLaunchOutcome::AlreadyOpen) => {
                diag(&settings_outcome_line("already-open"));
                Ok(())
            }
            Ok(SettingsLaunchOutcome::Launched) => {
                diag(&settings_outcome_line("launched"));
                Ok(())
            }
            Err(SettingsLaunchError::Check(error)) => {
                diag(&settings_outcome_line("check-failed"));
                Err(zbus::fdo::Error::Failed(format!(
                    "check Settings process: {error}"
                )))
            }
            Err(SettingsLaunchError::Spawn(error)) => {
                diag(&settings_outcome_line("spawn-failed"));
                Err(zbus::fdo::Error::Failed(format!("open Settings: {error}")))
            }
        }
    }

    fn scope_is_fresh(view: &crate::tray_endpoint::StateView) -> bool {
        view.current
            && view.snapshot.as_ref().is_some_and(|snapshot| {
                !snapshot.current_scope.is_empty() && !snapshot.current_output.is_empty()
            })
    }

    /// The exact menu-current pair for one view: fresh non-empty
    /// output/scope whose pair exists on the carried roster. The
    /// roster validates output keys and per-output workspace ids
    /// unique, so the pair matches at most one row; in Shared mode the
    /// same logical ws may exist on several outputs, and the carried
    /// output (resolved by the producer from the same read as the
    /// scope) selects exactly one. The producer snapshot owns what is
    /// current - an existing row queues even when the accepted roster
    /// still marks another row active (it may lag a screen switch).
    /// Stale state, a missing roster, or a missing pair refuses
    /// (`None`); no other output or workspace is ever substituted.
    fn current_pair(view: &crate::tray_endpoint::StateView) -> Option<(&str, &str, &str)> {
        if !Self::scope_is_fresh(view) {
            return None;
        }
        let snapshot = view.snapshot.as_ref()?;
        let roster = snapshot.roster.as_ref()?;
        let output = roster
            .outputs
            .iter()
            .find(|output| output.key == snapshot.current_output)?;
        let workspace = output
            .workspaces
            .iter()
            .find(|workspace| workspace.id == snapshot.current_scope)?;
        Some((
            roster.generation.as_str(),
            output.key.as_str(),
            workspace.id.as_str(),
        ))
    }

    pub(crate) fn current_toggle_request(&self) -> Option<WorkspaceToggleRequest> {
        let view = self.view();
        Self::current_pair(&view).map(|(generation, out, ws)| WorkspaceToggleRequest {
            generation: generation.to_owned(),
            out: out.to_owned(),
            ws: ws.to_owned(),
        })
    }

    /// Build the proofless v4 queue envelope for one captured toggle.
    /// Allocates the client command only when a send is about to happen.
    fn workspace_toggle_envelope(&self, request: &WorkspaceToggleRequest) -> String {
        let client_cmd = self
            .queue_counter
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1)
            .to_string();
        let envelope = WorkspaceToggleEnvelope {
            v: BROKER_VERSION,
            generation: &request.generation,
            client: WORKSPACE_SELECT_CLIENT,
            client_cmd: &client_cmd,
            command: WorkspaceSelectCommand {
                op: "toggle-workspace-tiling",
                out: &request.out,
                ws: &request.ws,
            },
        };
        serde_json::to_string(&envelope).expect("toggle envelope serializes")
    }

    /// Queue one captured toggle through `send` and admit only a bound
    /// `queued`/`duplicate` reply for the captured generation. The
    /// rendered checkmark never flips optimistically; it follows the
    /// next published snapshot.
    async fn request_toggle_with<F, Fut>(
        &self,
        request: WorkspaceToggleRequest,
        send: F,
    ) -> zbus::fdo::Result<()>
    where
        F: FnOnce(String) -> Fut,
        Fut: Future<Output = zbus::Result<String>>,
    {
        let envelope = self.workspace_toggle_envelope(&request);
        match send(envelope).await {
            Ok(reply) if workspace_select_reply_accepted(&reply, &request.generation) => {
                emit_tray_diag(&toggle_outcome_line(workspace_select_reply_outcome(&reply)));
                Ok(())
            }
            Ok(_) => {
                emit_tray_diag(&toggle_outcome_line("rejected"));
                Err(zbus::fdo::Error::Failed(
                    "workspace toggle was not queued".to_owned(),
                ))
            }
            Err(_) => {
                emit_tray_diag(&toggle_outcome_line("transport-failed"));
                Err(zbus::fdo::Error::Failed(
                    "workspace toggle transport failed".to_owned(),
                ))
            }
        }
    }

    pub(crate) fn request_default(&self, default_tiled: bool) -> zbus::fdo::Result<()> {
        self.request_default_with(default_tiled, persist_default_tiled, emit_tray_diag)
    }

    fn request_default_with(
        &self,
        default_tiled: bool,
        persist: impl FnOnce(bool) -> (Result<(), &'static str>, Result<(), &'static str>),
        mut diag: impl FnMut(&str),
    ) -> zbus::fdo::Result<()> {
        if !self.view().current {
            diag(&default_outcome_line(
                "persist",
                "stale-refused",
                default_tiled,
            ));
            return Err(zbus::fdo::Error::Failed(
                "workspace state is stale; default change refused".to_owned(),
            ));
        }
        // No optimistic flip: KWin publishes the default after configChanged.
        diag(&default_outcome_line("persist", "intent", default_tiled));
        let (write, reconfigure) = persist(default_tiled);
        match write {
            Ok(()) => {
                diag(&default_outcome_line("persist", "written", default_tiled));
            }
            Err(reason) => {
                diag(&default_outcome_line("persist", reason, default_tiled));
                return Err(zbus::fdo::Error::Failed("default write failed".to_owned()));
            }
        }
        match reconfigure {
            Ok(()) => {
                // Sent, not applied: the send succeeding never proves KWin applied it.
                diag(&default_outcome_line(
                    "reconfigure",
                    "sent-unconfirmed",
                    default_tiled,
                ));
                Ok(())
            }
            Err(reason) => {
                diag(&default_outcome_line("reconfigure", reason, default_tiled));
                // Write persisted; reconfigure failure keeps the click ok.
                Ok(())
            }
        }
    }

    pub fn status_notifier_item(&self) -> StatusNotifierItem {
        StatusNotifierItem {
            projection: self.clone(),
        }
    }

    pub fn menu(&self) -> DbusMenu {
        DbusMenu::new(self.clone())
    }

    fn lock_last_status(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        lock_poisoned_option(&self.last_status)
    }

    fn lock_last_menu(&self) -> std::sync::MutexGuard<'_, Option<MenuFingerprint>> {
        lock_poisoned_option(&self.last_menu)
    }

    fn lock_settings_process(&self) -> std::sync::MutexGuard<'_, Option<Child>> {
        lock_poisoned_option(&self.settings_process)
    }

    fn conflict_state(&self) -> bool {
        self.conflict.load(Ordering::Relaxed)
    }

    fn should_emit_conflict(&self, conflict: bool) -> bool {
        lock_poisoned_option(&self.last_conflict).as_ref() != Some(&conflict)
    }

    fn remember_conflict(&self, conflict: bool) {
        *lock_poisoned_option(&self.last_conflict) = Some(conflict);
    }

    fn overlay_icon_name_for(conflict: bool) -> &'static str {
        if conflict { OVERLAY_ICON_WARNING } else { "" }
    }

    fn view(&self) -> crate::tray_endpoint::StateView {
        let now_ms = self.started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        lock_tray_state(&self.state).view(now_ms)
    }

    fn status_for_view(view: &crate::tray_endpoint::StateView) -> &'static str {
        if view.current
            && view
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.enabled)
        {
            "Active"
        } else if view.current {
            "Passive"
        } else {
            "NeedsAttention"
        }
    }

    fn status(&self) -> &'static str {
        Self::status_for_view(&self.view())
    }

    fn status_label_for(status: &str) -> &'static str {
        match status {
            "Active" => "Enabled",
            "Passive" => "Disabled",
            "NeedsAttention" => "Unavailable",
            _ => unreachable!("status has a fixed SNI value"),
        }
    }

    fn status_label(&self) -> &'static str {
        Self::status_label_for(self.status())
    }

    /// Shared-menu `settingsAvailable` input: the baked absolute
    /// launcher predicate `launch_settings` itself uses, so an
    /// unconfigured build renders Settings (and the conflict link to
    /// it) disabled instead of offering a route that only errors.
    /// Independent of snapshot state; no filesystem/process probe.
    fn settings_available_for(executable: Option<&str>) -> bool {
        absolute_executable(executable).is_some()
    }

    fn should_emit_status(&self, status: &str) -> bool {
        self.lock_last_status().as_deref() != Some(status)
    }

    fn remember_status(&self, status: String) {
        *self.lock_last_status() = Some(status);
    }

    /// Fresh menu fingerprint for LayoutUpdated idempotence: `None` when
    /// stale/absent, otherwise the live scope/tiled/default plus the full
    /// roster, so a roster-only change updates the layout. Scope and
    /// roster ids are never logged.
    fn menu_fingerprint(&self) -> Option<MenuFingerprint> {
        let view = self.view();
        if !view.current {
            return None;
        }
        let snapshot = view.snapshot?;
        Some((
            snapshot.current_scope,
            snapshot.current_output,
            snapshot.tiled,
            snapshot.default_tiled,
            snapshot.roster.clone(),
        ))
    }

    fn should_emit_menu(&self, fingerprint: &Option<MenuFingerprint>) -> bool {
        *self.lock_last_menu() != *fingerprint
    }

    fn remember_menu(&self, fingerprint: Option<MenuFingerprint>) {
        *self.lock_last_menu() = fingerprint;
    }

    fn sni_changed(&self, status: &str, conflict: bool) -> HashMap<String, OwnedValue> {
        let label = Self::status_label_for(status);
        let mut changed = HashMap::new();
        changed.insert("Status".to_owned(), owned_string(status));
        changed.insert(
            "Title".to_owned(),
            owned_string(&format!("OmniTiler - {label}")),
        );
        changed.insert("IconName".to_owned(), owned_string(ICON_NAME));
        changed.insert(
            "OverlayIconName".to_owned(),
            owned_string(Self::overlay_icon_name_for(conflict)),
        );
        changed.insert("ToolTip".to_owned(), owned_tooltip(label));
        changed
    }

    /// Locked projection step for emission and tests: remembers status,
    /// menu, and conflict only on success; steady state stays silent.
    async fn emit_guarded<F, Fut>(&self, timeout: Duration, send: F) -> zbus::Result<()>
    where
        F: FnOnce(String, Option<MenuFingerprint>, bool, bool, bool, bool) -> Fut,
        Fut: Future<Output = zbus::Result<()>>,
    {
        let _notification_guard = self.notification_lock.lock().await;
        let status = self.status().to_owned();
        let menu = self.menu_fingerprint();
        let conflict = self.conflict_state();
        let status_changed = self.should_emit_status(&status);
        let menu_changed = self.should_emit_menu(&menu);
        let conflict_changed = self.should_emit_conflict(conflict);
        if !status_changed && !menu_changed && !conflict_changed {
            return Ok(());
        }
        with_emit_deadline(
            timeout,
            send(
                status.clone(),
                menu.clone(),
                conflict,
                status_changed,
                menu_changed,
                conflict_changed,
            ),
        )
        .await?;

        // Best-effort projection lines for the emitted signals only.
        let status_line = status_changed.then(|| status_projected_line(&status));
        let menu_line = menu_changed.then(|| match &menu {
            Some((_, _, tiled, default_tiled, _)) => {
                menu_projected_line(*tiled, *default_tiled)
            }
            None => "omnitiler:route-diag component=tray-endpoint stage=projection event=projected outcome=menu-updated stale=true"
                .to_string(),
        });
        let conflict_line = conflict_changed.then(|| conflict_projected_line(conflict));
        self.remember_status(status);
        self.remember_menu(menu);
        self.remember_conflict(conflict);
        drop(_notification_guard);
        if let Some(line) = status_line {
            emit_tray_diag(&line);
        }
        if let Some(line) = menu_line {
            emit_tray_diag(&line);
        }
        if let Some(line) = conflict_line {
            emit_tray_diag(&line);
        }
        Ok(())
    }

    pub async fn emit_changed(&self, connection: &zbus::Connection) -> zbus::Result<()> {
        // Status changes keep the SNI block; conflict changes add the overlay
        // block; menu-only changes emit LayoutUpdated alone.
        self.emit_guarded(
            NOTIFICATION_TIMEOUT,
            |status, _menu, conflict, status_changed, menu_changed, conflict_changed| async move {
                if status_changed {
                    let changed = self.sni_changed(&status, conflict);
                    connection
                        .emit_signal(
                            None::<&str>,
                            STATUS_NOTIFIER_ITEM_OBJECT,
                            DBUS_PROPERTIES_INTERFACE,
                            PROPERTIES_CHANGED_SIGNAL,
                            &(
                                STATUS_NOTIFIER_ITEM_INTERFACE,
                                changed,
                                Vec::<String>::new(),
                            ),
                        )
                        .await?;
                    let mut menu_status_changed = HashMap::new();
                    menu_status_changed
                        .insert("Status".to_owned(), owned_string(menu_status(&status)));
                    connection
                        .emit_signal(
                            None::<&str>,
                            self.menu_path(),
                            DBUS_PROPERTIES_INTERFACE,
                            PROPERTIES_CHANGED_SIGNAL,
                            &(
                                DBUS_MENU_INTERFACE,
                                menu_status_changed,
                                Vec::<String>::new(),
                            ),
                        )
                        .await?;
                    connection
                        .emit_signal(
                            None::<&str>,
                            STATUS_NOTIFIER_ITEM_OBJECT,
                            STATUS_NOTIFIER_ITEM_INTERFACE,
                            NEW_STATUS_SIGNAL,
                            &(status.as_str(),),
                        )
                        .await?;
                } else if conflict_changed {
                    let mut overlay_changed = HashMap::new();
                    overlay_changed.insert(
                        "OverlayIconName".to_owned(),
                        owned_string(Self::overlay_icon_name_for(conflict)),
                    );
                    connection
                        .emit_signal(
                            None::<&str>,
                            STATUS_NOTIFIER_ITEM_OBJECT,
                            DBUS_PROPERTIES_INTERFACE,
                            PROPERTIES_CHANGED_SIGNAL,
                            &(
                                STATUS_NOTIFIER_ITEM_INTERFACE,
                                overlay_changed,
                                Vec::<String>::new(),
                            ),
                        )
                        .await?;
                }
                if conflict_changed {
                    connection
                        .emit_signal(
                            None::<&str>,
                            STATUS_NOTIFIER_ITEM_OBJECT,
                            STATUS_NOTIFIER_ITEM_INTERFACE,
                            NEW_OVERLAY_ICON_SIGNAL,
                            &(),
                        )
                        .await?;
                }
                if status_changed || menu_changed || conflict_changed {
                    connection
                        .emit_signal(
                            None::<&str>,
                            self.menu_path(),
                            DBUS_MENU_INTERFACE,
                            LAYOUT_UPDATED_SIGNAL,
                            &(self.next_menu_revision(), 0_i32),
                        )
                        .await?;
                }
                Ok(())
            },
        )
        .await
    }

    /// Build the strict v4 queue envelope for one captured workspace
    /// selection: stored world generation, a fresh monotonic
    /// `clientCmd` in this sender's namespace, the exact
    /// `select-workspace` command, and the sibling renderer-input proof
    /// bound to the captured rendered revision and exact target.
    /// Allocates the client command only when a send is about to happen.
    fn workspace_select_envelope(&self, request: &WorkspaceSelectRequest) -> String {
        let client_cmd = self
            .queue_counter
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1)
            .to_string();
        let envelope = WorkspaceSelectEnvelope {
            v: BROKER_VERSION,
            generation: &request.generation,
            client: WORKSPACE_SELECT_CLIENT,
            client_cmd: &client_cmd,
            command: WorkspaceSelectCommand {
                op: "select-workspace",
                out: &request.out,
                ws: &request.ws,
            },
            renderer_input: RendererInputProof {
                rev: &request.revision,
                target: WorkspaceSelectTarget {
                    kind: "workspace",
                    out: &request.out,
                    ws: &request.ws,
                },
            },
        };
        serde_json::to_string(&envelope).expect("select envelope serializes")
    }

    /// Send one captured selection through `send` and admit only a bound
    /// `queued`/`duplicate` reply for the captured generation. Every
    /// other outcome refuses without touching tray state: the rendered
    /// checkmark never flips optimistically; it follows the next
    /// published snapshot. No tray lock is held across the send.
    async fn request_workspace_select_with<F, Fut>(
        &self,
        request: WorkspaceSelectRequest,
        send: F,
    ) -> zbus::fdo::Result<()>
    where
        F: FnOnce(String) -> Fut,
        Fut: Future<Output = zbus::Result<String>>,
    {
        let envelope = self.workspace_select_envelope(&request);
        match send(envelope).await {
            Ok(reply) if workspace_select_reply_accepted(&reply, &request.generation) => {
                emit_tray_diag(&select_outcome_line(workspace_select_reply_outcome(&reply)));
                Ok(())
            }
            Ok(_) => {
                emit_tray_diag(&select_outcome_line("rejected"));
                Err(zbus::fdo::Error::Failed(
                    "workspace selection was not queued".to_owned(),
                ))
            }
            Err(_) => {
                emit_tray_diag(&select_outcome_line("transport-failed"));
                Err(zbus::fdo::Error::Failed(
                    "workspace selection transport failed".to_owned(),
                ))
            }
        }
    }

    fn next_menu_revision(&self) -> u32 {
        self.menu_revision
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1)
    }

    fn current_menu_revision(&self) -> u32 {
        self.menu_revision.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Debug)]
pub struct StatusNotifierItem {
    projection: TrayProjection,
}

impl StatusNotifierItem {
    pub const OBJECT: &str = STATUS_NOTIFIER_ITEM_OBJECT;

    pub fn menu_path(&self) -> OwnedObjectPath {
        self.projection
            .menu_path()
            .try_into()
            .expect("incarnation menu path is a valid object path")
    }
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItem {
    #[zbus(property)]
    fn category(&self) -> &'static str {
        "SystemServices"
    }

    #[zbus(property)]
    fn id(&self) -> &'static str {
        "omnitiler"
    }

    #[zbus(property)]
    fn title(&self) -> String {
        format!("OmniTiler - {}", self.projection.status_label())
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        self.projection.status()
    }

    #[zbus(property)]
    fn window_id(&self) -> i32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &'static str {
        ICON_NAME
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        icon_pixmap()
    }

    #[zbus(property)]
    fn overlay_icon_name(&self) -> &'static str {
        TrayProjection::overlay_icon_name_for(self.projection.conflict_state())
    }

    #[zbus(property)]
    fn overlay_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        Vec::new()
    }

    #[zbus(property)]
    fn attention_movie_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    #[allow(clippy::type_complexity)]
    fn tool_tip(&self) -> (String, Vec<(i32, i32, Vec<u8>)>, String, String) {
        (
            ICON_NAME.to_owned(),
            icon_pixmap(),
            TOOLTIP_TITLE.to_owned(),
            self.projection.status_label().to_owned(),
        )
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        // Left-click opens the menu; Activate stays a no-op.
        true
    }

    #[zbus(property, name = "Menu")]
    fn menu(&self) -> OwnedObjectPath {
        self.menu_path()
    }

    fn activate(&self, _x: i32, _y: i32) -> zbus::fdo::Result<()> {
        Ok(())
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {}

    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_status(emitter: SignalEmitter<'_>, status: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_overlay_icon(emitter: SignalEmitter<'_>) -> zbus::Result<()>;
}

#[derive(Clone, Debug, Serialize, Type)]
pub struct MenuLayout {
    pub id: i32,
    pub properties: HashMap<String, OwnedValue>,
    pub children: Vec<OwnedValue>,
}

fn menu_id_for_kind(kind: AppMenuRowKind) -> i32 {
    match kind {
        AppMenuRowKind::Conflict => MENU_ID_CONFLICT,
        AppMenuRowKind::Status => MENU_ID_STATUS,
        AppMenuRowKind::Current => MENU_ID_TILE_TOGGLE,
        AppMenuRowKind::Default => MENU_ID_DEFAULT,
        AppMenuRowKind::Settings => MENU_ID_SETTINGS,
        AppMenuRowKind::Output | AppMenuRowKind::Workspace => {
            unreachable!("heading and workspace rows allocate dynamic ids")
        }
        AppMenuRowKind::Quit => {
            unreachable!("KDE adapter supplies no Quit")
        }
    }
}

/// One rendered menu entry with its resolved id: `kind: None` marks a
/// separator. Owned so a render can be completed under the allocator
/// lock and used after it drops.
#[derive(Clone, Debug)]
struct RenderedRow {
    id: i32,
    kind: Option<AppMenuRowKind>,
    label: String,
    enabled: bool,
    checked: bool,
    workspace_index: Option<(usize, usize)>,
    /// Submenu children (only the `Default` parent carries any):
    /// `(id, label, checked)` per choice, in menu order.
    children: Vec<(i32, String, bool)>,
}

#[derive(Clone, Debug)]
pub struct DbusMenu {
    projection: TrayProjection,
}

impl DbusMenu {
    pub const OBJECT: &str = MENU_OBJECT;

    pub(crate) fn new(projection: TrayProjection) -> Self {
        Self { projection }
    }

    /// Host inputs for `tiler_core::app_menu::app_menu_rows`, derived
    /// from a single state view so status, current, default, and the
    /// workspace roster can never straddle an invalidation
    /// (unavailable status beside actionable stale rows). Outputs come
    /// only from a current snapshot's published roster, in source
    /// order, each workspace a numbered row at its published ordinal;
    /// no append or fullscreen slot is minted (the trailing spare is
    /// a numbered row and fullscreen contributes no row). Missing,
    /// invalidated, or roster-less state stays empty/`None` so core
    /// disables the stateful rows and no workspace rows render. The
    /// current row is enabled exactly when the toggle resolver pair
    /// resolves, matching toggle invocability. Known status labels
    /// stay host-supplied; unknown renders core's `Status
    /// unavailable` fallback (SNI title/tooltip keep `Unavailable`
    /// via `status_label`).
    fn app_menu_input(&self, view: &crate::tray_endpoint::StateView) -> AppMenuInput {
        let status = TrayProjection::status_for_view(view);
        let fresh = if view.current {
            view.snapshot.as_ref()
        } else {
            None
        };
        let outputs = fresh
            .and_then(|snapshot| snapshot.roster.as_ref())
            .map(|roster| {
                roster
                    .outputs
                    .iter()
                    .map(|output| AppMenuOutput {
                        key: output.key.clone(),
                        origin: output.origin,
                        primary: output.primary,
                        workspaces: output
                            .workspaces
                            .iter()
                            .map(|workspace| AppMenuWorkspace {
                                target: AppMenuWorkspaceTarget::Numbered(workspace.ordinal),
                                occupancy_unknown: workspace.occupancy_unknown,
                                spare: workspace.spare,
                                active: workspace.active,
                                selectable: workspace.selectable,
                            })
                            .collect(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        AppMenuInput {
            conflict_label: self
                .projection
                .conflict_state()
                .then(|| CONFLICT_LABEL.to_owned()),
            status_label: if status == "NeedsAttention" {
                None
            } else {
                Some(TrayProjection::status_label_for(status).to_owned())
            },
            current_tiled: if TrayProjection::current_pair(view).is_some() {
                fresh.map(|snapshot| snapshot.tiled)
            } else {
                None
            },
            default_tiled: fresh.map(|snapshot| snapshot.default_tiled),
            outputs,
            settings_available: TrayProjection::settings_available_for(SETTINGS_EXECUTABLE),
            quit_supported: false,
        }
    }

    /// Dynamic-row allocation identity of the view being rendered.
    fn snapshot_key(view: &crate::tray_endpoint::StateView) -> SnapshotMenuKey {
        match view.snapshot.as_ref() {
            Some(snapshot) => (
                snapshot.generation.clone(),
                snapshot.revision.to_string(),
                snapshot
                    .roster
                    .as_ref()
                    .map(|roster| roster.generation.clone())
                    .unwrap_or_default(),
                snapshot
                    .roster
                    .as_ref()
                    .map(|roster| roster.revision.clone())
                    .unwrap_or_default(),
            ),
            None => (String::new(), String::new(), String::new(), String::new()),
        }
    }

    /// Render the current menu rows with dynamic ids resolved, in
    /// render order; separators carry `kind: None`. Workspace ids key
    /// on the exact published output/workspace pair named by the
    /// row's `workspace_index`; headings key on display position.
    /// Allocation prunes/reuses per the projection allocator, so
    /// re-rendering the same snapshot is stable and a refreshed
    /// snapshot never reuses an id for a different target.
    fn render(&self) -> (crate::tray_endpoint::StateView, Vec<RenderedRow>) {
        // One allocator critical section covers obtaining the current
        // view and assigning every dynamic id for that view, so
        // concurrent renders can never alternate snapshot keys
        // mid-render or invalidate ids just assigned for the newer
        // snapshot. Lock order: allocator, then state (inside
        // `view`); the guard drops on return, before any bus I/O.
        let mut allocator = self.projection.lock_dyn_rows();
        let view = self.projection.view();
        let input = self.app_menu_input(&view);
        let core_rows = app_menu_rows(&input);
        let key = Self::snapshot_key(&view);
        let roster = view
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.roster.as_ref());
        let mut rendered = Vec::with_capacity(core_rows.len() + 2);
        let mut rendered_any = false;
        let mut display_index = 0_usize;
        for row in &core_rows {
            // Resolve the row's id first: at dynamic-id exhaustion the
            // row (and its separator) is omitted while static rows
            // still render, so the menu stays readable.
            let id = match row.kind {
                AppMenuRowKind::Output => {
                    let id = alloc_dyn_row_id(
                        &mut allocator,
                        &key,
                        DynRowKey::Heading {
                            index: display_index,
                        },
                    );
                    display_index += 1;
                    id
                }
                AppMenuRowKind::Workspace => {
                    // Rows were minted from this same view's roster, so
                    // the exact pair always resolves; there is no
                    // synthetic fallback target.
                    let (group, within) = row
                        .workspace_index
                        .expect("workspace row from this render carries its index");
                    let output = roster
                        .and_then(|roster| roster.outputs.get(group))
                        .expect("workspace group from this render resolves");
                    let workspace = output
                        .workspaces
                        .get(within)
                        .expect("workspace row from this render resolves");
                    alloc_dyn_row_id(
                        &mut allocator,
                        &key,
                        DynRowKey::Workspace {
                            output_key: output.key.clone(),
                            workspace_id: workspace.id.clone(),
                        },
                    )
                }
                kind => Some(menu_id_for_kind(kind)),
            };
            let Some(id) = id else {
                continue;
            };
            if row.separator_before
                && rendered_any
                && let Some(separator_id) = alloc_dyn_row_id(
                    &mut allocator,
                    &key,
                    DynRowKey::Separator {
                        position: rendered.len(),
                    },
                )
            {
                rendered.push(RenderedRow {
                    id: separator_id,
                    kind: None,
                    label: String::new(),
                    enabled: true,
                    checked: false,
                    workspace_index: None,
                    children: Vec::new(),
                });
            }
            let children = row
                .children
                .iter()
                .map(|child| {
                    let child_id = match child.choice {
                        tiler_core::app_menu::AppMenuDefaultChoice::Tiled => MENU_ID_DEFAULT_TILED,
                        tiler_core::app_menu::AppMenuDefaultChoice::Floating => {
                            MENU_ID_DEFAULT_FLOATING
                        }
                    };
                    (child_id, child.label.to_owned(), child.checked)
                })
                .collect();
            rendered.push(RenderedRow {
                id,
                kind: Some(row.kind),
                label: row.label.as_ref().to_owned(),
                enabled: row.enabled,
                checked: row.checked,
                workspace_index: row.workspace_index,
                children,
            });
            rendered_any = true;
        }
        (view, rendered)
    }

    pub fn layout(&self) -> MenuLayout {
        let (_view, rows) = self.render();
        let mut children = Vec::with_capacity(rows.len());
        for row in &rows {
            let item = match row.kind {
                Some(_) => self.row_item(row),
                None => Self::separator_item(row.id),
            };
            children.push(menu_value(item));
        }
        MenuLayout {
            id: 0,
            properties: HashMap::new(),
            children,
        }
    }

    fn separator_item(id: i32) -> MenuLayout {
        MenuLayout {
            id,
            properties: HashMap::from([
                ("type".to_owned(), owned_string("separator")),
                ("visible".to_owned(), OwnedValue::from(true)),
            ]),
            children: Vec::new(),
        }
    }

    fn row_item(&self, row: &RenderedRow) -> MenuLayout {
        let mut properties = HashMap::from([
            ("label".to_owned(), owned_string(&row.label)),
            ("enabled".to_owned(), OwnedValue::from(row.enabled)),
            ("visible".to_owned(), OwnedValue::from(true)),
        ]);
        if !row.children.is_empty() {
            properties.insert("children-display".to_owned(), owned_string("submenu"));
        }
        // Checkmarks strictly mirror published state: workspace rows
        // carry `active` from the roster and the current row its
        // tiled state. Nothing flips on click; the next snapshot does.
        let toggle_type = match row.kind {
            Some(AppMenuRowKind::Current | AppMenuRowKind::Workspace) => Some("checkmark"),
            _ => None,
        };
        if let Some(toggle_type) = toggle_type {
            properties.insert("toggle-type".to_owned(), owned_string(toggle_type));
            properties.insert(
                "toggle-state".to_owned(),
                OwnedValue::from(if row.checked { 1_i32 } else { 0_i32 }),
            );
        }
        let children = row
            .children
            .iter()
            .map(|(child_id, label, checked)| {
                menu_value(Self::submenu_child_item(*child_id, label, *checked))
            })
            .collect();
        MenuLayout {
            id: row.id,
            properties,
            children,
        }
    }

    /// One submenu child item (`Tiled`/`Floating`): radio toggle
    /// mirroring the core-checked state; no children of its own.
    fn submenu_child_item(child_id: i32, label: &str, checked: bool) -> MenuLayout {
        MenuLayout {
            id: child_id,
            properties: HashMap::from([
                ("label".to_owned(), owned_string(label)),
                ("enabled".to_owned(), OwnedValue::from(true)),
                ("visible".to_owned(), OwnedValue::from(true)),
                ("toggle-type".to_owned(), owned_string("radio")),
                (
                    "toggle-state".to_owned(),
                    OwnedValue::from(if checked { 1_i32 } else { 0_i32 }),
                ),
            ]),
            children: Vec::new(),
        }
    }

    /// Resolve any rendered item id against one render: top-level
    /// rows and separators first, then submenu children (the
    /// new-workspaces choices), which live only inside their parent
    /// row. Ids absent from this render (unknown default, stale or
    /// retired) resolve to `None`.
    fn resolve_item(&self, rows: &[RenderedRow], id: i32) -> Option<MenuLayout> {
        for row in rows {
            if row.id == id {
                return Some(match row.kind {
                    Some(_) => self.row_item(row),
                    None => Self::separator_item(row.id),
                });
            }
        }
        for row in rows {
            for (child_id, label, checked) in &row.children {
                if *child_id == id {
                    return Some(Self::submenu_child_item(*child_id, label, *checked));
                }
            }
        }
        None
    }

    /// Every rendered item in depth-first order (parent, then its
    /// submenu children), for the empty-ids group-properties case.
    fn all_items(&self, rows: &[RenderedRow]) -> Vec<MenuLayout> {
        let mut items = Vec::new();
        for row in rows {
            items.push(match row.kind {
                Some(_) => self.row_item(row),
                None => Self::separator_item(row.id),
            });
            for (child_id, label, checked) in &row.children {
                items.push(Self::submenu_child_item(*child_id, label, *checked));
            }
        }
        items
    }

    /// Resolve one dynamic workspace row id against the *current*
    /// render only. Any mismatch - stale or superseded id, disabled
    /// row, no current roster, invalidated snapshot - refuses without
    /// sending. The returned request captures the rendered world
    /// generation/revision and the exact published pair.
    fn resolve_workspace_click(
        &self,
        view: &crate::tray_endpoint::StateView,
        rows: &[RenderedRow],
        id: i32,
    ) -> Option<WorkspaceSelectRequest> {
        if !view.current {
            return None;
        }
        let roster = view
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.roster.as_ref())?;
        let row = rows.iter().find(|row| row.id == id)?;
        if row.kind != Some(AppMenuRowKind::Workspace) || !row.enabled {
            return None;
        }
        let (group, within) = row.workspace_index?;
        let output = roster.outputs.get(group)?;
        let workspace = output.workspaces.get(within)?;
        if !workspace.selectable {
            return None;
        }
        Some(WorkspaceSelectRequest {
            generation: roster.generation.clone(),
            revision: roster.revision.clone(),
            out: output.key.clone(),
            ws: workspace.id.clone(),
        })
    }

    /// Menu `Event` dispatch. Static rows keep their existing routes;
    /// dynamic workspace rows resolve against the current render and
    /// queue the exact selection on the serving connection, refusing
    /// fail-closed on stale, disabled, heading, or separator ids. No
    /// tray lock is held across the planner send, and no checkmark
    /// flips optimistically.
    async fn dispatch_event(
        &self,
        id: i32,
        event_id: &str,
        connection: Option<&zbus::Connection>,
    ) -> zbus::fdo::Result<()> {
        if event_id != "clicked" {
            return Ok(());
        }
        match id {
            MENU_ID_SETTINGS => return self.projection.launch_settings(),
            MENU_ID_CONFLICT => {
                // No conflict row is rendered; ignore stray clicks.
                if !self.projection.conflict_state() {
                    return Ok(());
                }
                return self.projection.launch_settings();
            }
            MENU_ID_TILE_TOGGLE => {
                let Some(request) = self.projection.current_toggle_request() else {
                    emit_tray_diag(&toggle_outcome_line("stale-refused"));
                    return Err(zbus::fdo::Error::Failed(
                        "workspace state is stale; toggle refused".to_owned(),
                    ));
                };
                let Some(connection) = connection else {
                    emit_tray_diag(&toggle_outcome_line("transport-failed"));
                    return Err(zbus::fdo::Error::Failed(
                        "workspace toggle transport unavailable".to_owned(),
                    ));
                };
                return self
                    .projection
                    .request_toggle_with(request, |envelope| {
                        let connection = connection.clone();
                        async move { send_queue_command(&connection, &envelope).await }
                    })
                    .await;
            }
            MENU_ID_DEFAULT_TILED => return self.projection.request_default(true),
            MENU_ID_DEFAULT_FLOATING => return self.projection.request_default(false),
            _ => {}
        }
        if id < FIRST_DYNAMIC_MENU_ID {
            return Ok(());
        }
        // Dynamic row: resolve against one atomic render only. The
        // allocator guard drops inside `render`, before any send.
        let (view, rows) = self.render();
        let Some(request) = self.resolve_workspace_click(&view, &rows, id) else {
            emit_tray_diag(&select_outcome_line("stale-refused"));
            return Err(zbus::fdo::Error::Failed(
                "workspace selection is stale; refused".to_owned(),
            ));
        };
        let Some(connection) = connection else {
            emit_tray_diag(&select_outcome_line("transport-failed"));
            return Err(zbus::fdo::Error::Failed(
                "workspace selection transport unavailable".to_owned(),
            ));
        };
        self.projection
            .request_workspace_select_with(request, |envelope| {
                let connection = connection.clone();
                async move { send_queue_command(&connection, &envelope).await }
            })
            .await
    }
}

#[cfg(test)]
fn is_menu_event(id: i32, event_id: &str) -> bool {
    event_id == "clicked"
        && matches!(
            id,
            MENU_ID_SETTINGS
                | MENU_ID_CONFLICT
                | MENU_ID_TILE_TOGGLE
                | MENU_ID_DEFAULT_TILED
                | MENU_ID_DEFAULT_FLOATING
        )
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl DbusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &'static str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        menu_status(self.projection.status())
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    fn get_layout(
        &self,
        parent_id: i32,
        recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> zbus::fdo::Result<(u32, MenuLayout)> {
        let mut layout = if parent_id == 0 {
            self.layout()
        } else {
            // Resolve against the current render only: an id from a
            // superseded snapshot (or a retired separator id) refuses
            // instead of answering for a different row. Submenu
            // children (ids 10/11) resolve inside their parent row.
            let (_view, rows) = self.render();
            match self.resolve_item(&rows, parent_id) {
                Some(item) => item,
                None => return Err(zbus::fdo::Error::Failed("unknown menu item".to_owned())),
            }
        };
        limit_layout_depth(&mut layout, recursion_depth);
        Ok((self.projection.current_menu_revision(), layout))
    }

    fn get_property(&self, id: i32, property: String) -> zbus::fdo::Result<OwnedValue> {
        let (_view, rows) = self.render();
        let item = self
            .resolve_item(&rows, id)
            .ok_or_else(|| zbus::fdo::Error::Failed("unknown menu item".to_owned()))?;
        item.properties
            .get(&property)
            .cloned()
            .ok_or_else(|| zbus::fdo::Error::Failed("unknown menu property".to_owned()))
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let (_view, rows) = self.render();
        let items: Vec<MenuLayout> = if ids.is_empty() {
            self.all_items(&rows)
        } else {
            ids.iter()
                .filter_map(|id| self.resolve_item(&rows, *id))
                .collect()
        };
        items
            .into_iter()
            .map(|item| {
                let properties = if property_names.is_empty() {
                    item.properties
                } else {
                    item.properties
                        .into_iter()
                        .filter(|(name, _)| property_names.contains(name))
                        .collect()
                };
                (item.id, properties)
            })
            .collect()
    }

    async fn event(
        &self,
        id: i32,
        event_id: &str,
        _data: OwnedValue,
        _timestamp: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        self.dispatch_event(id, event_id, Some(emitter.connection()))
            .await
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: SignalEmitter<'_>,
        revision: u32,
        parent_id: i32,
    ) -> zbus::Result<()>;
}

/// Bound a built layout to `recursion_depth` (canonical DBusMenu
/// semantics): any negative depth keeps every level, `0` keeps no
/// children, `n > 0` keeps children up to `n` levels below the
/// requested item. Children travel as opaque variants, so each is
/// decoded, trimmed, and re-encoded in place.
fn limit_layout_depth(layout: &mut MenuLayout, recursion_depth: i32) {
    if recursion_depth == 0 {
        layout.children.clear();
        return;
    }
    if recursion_depth < 0 {
        return;
    }
    for child in &mut layout.children {
        if let Ok((id, properties, children)) =
            child.downcast_ref::<(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>()
        {
            let mut inner = MenuLayout {
                id,
                properties,
                children,
            };
            limit_layout_depth(&mut inner, recursion_depth - 1);
            *child = menu_value(inner);
        }
    }
}

fn menu_value(layout: MenuLayout) -> OwnedValue {
    StructureBuilder::new()
        .add_field(layout.id)
        .add_field(layout.properties)
        .add_field(layout.children)
        .build()
        .expect("menu layout is representable on D-Bus")
        .try_into()
        .expect("menu layout value is owned")
}

fn owned_string(value: &str) -> OwnedValue {
    Value::from(value.to_owned())
        .try_into()
        .expect("menu string value is owned")
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;
    use crate::tray_endpoint::{RosterOutput, RosterWorkspace};

    type IconPixmap = Vec<(i32, i32, Vec<u8>)>;
    type ToolTip = (String, IconPixmap, String, String);

    fn projection(enabled: Option<bool>, started: Instant) -> TrayProjection {
        projection_full(enabled, Some(true), Some(true), started)
    }

    /// Roster-backed paired snapshot: current output/scope resolve to
    /// the sample roster's active row, so the toggle row is enabled
    /// and carries the published tiled checkmark.
    fn projection_paired(
        enabled: bool,
        tiled: bool,
        default_tiled: bool,
        started: Instant,
    ) -> TrayProjection {
        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        state
            .lock()
            .unwrap()
            .publish_snapshot(
                crate::tray_endpoint::TRAY_SCHEMA,
                "generation".to_owned(),
                0,
                enabled,
                "out-a".to_owned(),
                "wl-1".to_owned(),
                tiled,
                default_tiled,
                roster_wire_json(&sample_roster("1")),
                0,
            )
            .unwrap();
        TrayProjection::new(state, started)
    }

    fn projection_full(
        enabled: Option<bool>,
        tiled: Option<bool>,
        default_tiled: Option<bool>,
        started: Instant,
    ) -> TrayProjection {
        let state = Arc::new(Mutex::new(TrayState::default()));
        let mut guard = state.lock().unwrap();
        guard.owner_changed(Some(":kwin"));
        if let (Some(enabled), Some(tiled), Some(default_tiled)) = (enabled, tiled, default_tiled) {
            guard
                .publish_snapshot(
                    crate::tray_endpoint::TRAY_SCHEMA,
                    "generation".to_owned(),
                    0,
                    enabled,
                    "out-a".to_owned(),
                    "ws-1".to_owned(),
                    tiled,
                    default_tiled,
                    "null".to_owned(),
                    0,
                )
                .unwrap();
        }
        drop(guard);
        TrayProjection::new(state, started)
    }

    #[test]
    fn status_follows_fresh_endpoint_state() {
        let enabled = projection(Some(true), Instant::now());
        assert_eq!(enabled.status(), "Active");

        let disabled = projection(Some(false), Instant::now());
        assert_eq!(disabled.status(), "Passive");

        let absent = projection(None, Instant::now());
        assert_eq!(absent.status(), "NeedsAttention");
    }

    #[test]
    fn invalidated_endpoint_state_is_needs_attention() {
        // Lifetime validity: age alone never expires a snapshot; owner
        // loss (explicit invalidation) does, immediately.
        let state = Arc::new(Mutex::new(TrayState::default()));
        {
            let mut guard = state.lock().unwrap();
            guard.owner_changed(Some(":kwin"));
            guard
                .publish_snapshot(
                    crate::tray_endpoint::TRAY_SCHEMA,
                    "generation".to_owned(),
                    0,
                    true,
                    "out-a".to_owned(),
                    "ws-1".to_owned(),
                    true,
                    true,
                    "null".to_owned(),
                    0,
                )
                .unwrap();
        }
        let projection = TrayProjection::new(Arc::clone(&state), Instant::now());
        assert_eq!(projection.status(), "Active");
        state.lock().unwrap().owner_changed(None);
        assert_eq!(projection.status(), "NeedsAttention");
    }

    #[test]
    fn invalidated_active_state_is_not_suppressed_by_the_status_cache() {
        let state = Arc::new(Mutex::new(TrayState::default()));
        {
            let mut guard = state.lock().unwrap();
            guard.owner_changed(Some(":kwin"));
            guard
                .publish_snapshot(
                    crate::tray_endpoint::TRAY_SCHEMA,
                    "generation".to_owned(),
                    0,
                    true,
                    "out-a".to_owned(),
                    "ws-1".to_owned(),
                    true,
                    true,
                    "null".to_owned(),
                    0,
                )
                .unwrap();
        }
        let projection = TrayProjection::new(Arc::clone(&state), Instant::now());
        projection.remember_status("Active".to_owned());
        state.lock().unwrap().owner_changed(None);

        assert_eq!(projection.status(), "NeedsAttention");
        assert!(projection.should_emit_status("NeedsAttention"));
    }

    #[test]
    fn status_notifications_are_idempotent_until_status_changes() {
        let projection = projection(Some(true), Instant::now());
        assert!(projection.should_emit_status("Active"));
        projection.remember_status("Active".to_owned());
        assert!(!projection.should_emit_status("Active"));
        assert!(projection.should_emit_status("Passive"));
    }

    #[test]
    fn poisoned_tray_locks_recover_to_fresh_observation_and_round_trip() {
        // Row Q: poisoned tray locks recover at the boundary instead of
        // panicking; the recovered projection serves no stale snapshot and
        // a fresh publish round-trips back to Active.
        let made = projection(Some(true), Instant::now());
        assert_eq!(made.status(), "Active");
        made.remember_status("Active".to_owned());
        for poison in [
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = made.state.lock().unwrap();
                panic!("inject tray state poison");
            })),
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = made.last_status.lock().unwrap();
                panic!("inject status cache poison");
            })),
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _guard = made.settings_process.lock().unwrap();
                panic!("inject settings handle poison");
            })),
        ] {
            assert!(poison.is_err());
        }
        assert!(made.state.is_poisoned());
        assert!(made.last_status.is_poisoned());
        assert!(made.settings_process.is_poisoned());
        assert_eq!(
            made.status(),
            "NeedsAttention",
            "recovered state must not serve the pre-poison snapshot"
        );
        assert!(!made.state.is_poisoned());
        assert!(
            made.should_emit_status("NeedsAttention"),
            "recovered cache forces one fresh re-emission"
        );
        assert!(!made.last_status.is_poisoned());
        made.remember_status("NeedsAttention".to_owned());
        assert!(!made.should_emit_status("NeedsAttention"));
        assert!(
            made.lock_settings_process().is_none(),
            "recovered handle store is usable and empty"
        );
        assert!(!made.settings_process.is_poisoned());
        made.state
            .lock()
            .unwrap()
            .publish_snapshot(
                crate::tray_endpoint::TRAY_SCHEMA,
                "generation".to_owned(),
                1,
                true,
                "out-a".to_owned(),
                "ws-1".to_owned(),
                true,
                true,
                "null".to_owned(),
                0,
            )
            .expect("next fresh publish converges");
        assert_eq!(made.status(), "Active");
    }

    #[test]
    fn emission_deadline_releases_lock_and_leaves_status_unremembered_for_retry() {
        // Row P: a hung signal block under the notification lock times out,
        // releases the lock, and leaves the status unremembered so a later
        // fresh projection retries; the retry then remembers normally.
        let made = projection(Some(true), Instant::now());
        assert!(made.should_emit_status("Active"));
        let hung = zbus::block_on(
            made.emit_guarded(Duration::from_millis(20), |_, _, _, _, _, _| {
                std::future::pending::<zbus::Result<()>>()
            }),
        );
        assert!(hung.is_err(), "hung emission must time out");
        assert!(
            made.notification_lock.try_lock().is_some(),
            "deadline must release the notification lock"
        );
        assert!(
            made.should_emit_status("Active"),
            "timed-out status stays unremembered for a later retry"
        );
        zbus::block_on(
            made.emit_guarded(Duration::from_secs(2), |_, _, _, _, _, _| async { Ok(()) }),
        )
        .expect("later fresh projection retries");
        assert!(!made.should_emit_status("Active"));
    }

    #[test]
    fn status_notification_signal_contract_includes_sni_updates() {
        let new_status = zbus::message::Message::signal(
            STATUS_NOTIFIER_ITEM_OBJECT,
            STATUS_NOTIFIER_ITEM_INTERFACE,
            NEW_STATUS_SIGNAL,
        )
        .unwrap()
        .build(&("Active",))
        .unwrap();
        assert_eq!(new_status.body().signature().to_string(), "s");

        let properties_changed = zbus::message::Message::signal(
            STATUS_NOTIFIER_ITEM_OBJECT,
            DBUS_PROPERTIES_INTERFACE,
            PROPERTIES_CHANGED_SIGNAL,
        )
        .unwrap()
        .build(&(
            STATUS_NOTIFIER_ITEM_INTERFACE,
            HashMap::<String, OwnedValue>::new(),
            Vec::<String>::new(),
        ))
        .unwrap();
        assert_eq!(
            properties_changed.body().signature().to_string(),
            "(sa{sv}as)"
        );

        let layout_updated =
            zbus::message::Message::signal(MENU_OBJECT, DBUS_MENU_INTERFACE, LAYOUT_UPDATED_SIGNAL)
                .unwrap()
                .build(&(1_u32, 0_i32))
                .unwrap();
        assert_eq!(layout_updated.body().signature().to_string(), "(ui)");

        let mut menu_changed = HashMap::new();
        menu_changed.insert("Status".to_owned(), owned_string("normal"));
        let menu_properties_changed = zbus::message::Message::signal(
            MENU_OBJECT,
            DBUS_PROPERTIES_INTERFACE,
            PROPERTIES_CHANGED_SIGNAL,
        )
        .unwrap()
        .build(&(DBUS_MENU_INTERFACE, menu_changed, Vec::<String>::new()))
        .unwrap();
        assert_eq!(
            menu_properties_changed.body().signature().to_string(),
            "(sa{sv}as)"
        );
        let body: (String, HashMap<String, OwnedValue>, Vec<String>) =
            menu_properties_changed.body().deserialize().unwrap();
        assert_eq!(body.0, DBUS_MENU_INTERFACE);
        assert!(body.1.contains_key("Status"));
        assert_eq!(
            body.1["Status"].downcast_ref::<String>().ok(),
            Some("normal".to_owned())
        );
    }

    #[test]
    fn menu_layout_has_status_toggle_default_submenu_and_settings() {
        let menu = projection_paired(true, true, true, Instant::now()).menu();
        // No conflict: the optional row is absent. The retired heading
        // (id 4) and Quit do not exist; retained ids keep their order.
        // The new-workspaces default is one submenu parent row whose
        // Tiled/Floating children carry the radio state.
        assert_eq!(
            layout_rows(&menu),
            vec![
                (
                    MENU_ID_STATUS,
                    "Enabled".to_owned(),
                    false,
                    None,
                    None,
                    Some(true),
                ),
                (
                    MENU_ID_TILE_TOGGLE,
                    "Tile current workspace".to_owned(),
                    true,
                    Some(1),
                    Some("checkmark".to_owned()),
                    Some(true),
                ),
                (
                    MENU_ID_DEFAULT,
                    "New workspaces: Tiled".to_owned(),
                    true,
                    None,
                    None,
                    Some(true),
                ),
                (
                    101,
                    "Workspace 1".to_owned(),
                    true,
                    Some(1),
                    Some("checkmark".to_owned()),
                    Some(true),
                ),
                (
                    103,
                    "Workspace 2 (spare)".to_owned(),
                    false,
                    Some(0),
                    Some("checkmark".to_owned()),
                    Some(true),
                ),
                (
                    104,
                    "Workspace 3 (occupancy unknown)".to_owned(),
                    true,
                    Some(0),
                    Some("checkmark".to_owned()),
                    Some(true),
                ),
                (
                    MENU_ID_SETTINGS,
                    "Settings...".to_owned(),
                    TrayProjection::settings_available_for(SETTINGS_EXECUTABLE),
                    None,
                    None,
                    Some(true),
                ),
            ]
        );
        assert_eq!(
            child_rows(&menu, MENU_ID_DEFAULT),
            vec![
                (
                    MENU_ID_DEFAULT_TILED,
                    "Tiled".to_owned(),
                    true,
                    Some(1),
                    Some("radio".to_owned()),
                    Some(true),
                ),
                (
                    MENU_ID_DEFAULT_FLOATING,
                    "Floating".to_owned(),
                    true,
                    Some(0),
                    Some("radio".to_owned()),
                    Some(true),
                ),
            ]
        );
        assert_eq!(<MenuLayout as Type>::SIGNATURE.to_string(), "(ia{sv}av)");
    }

    #[test]
    fn settings_availability_follows_the_baked_launcher_predicate() {
        // Pure seam over the compile-time launcher: no process starts.
        assert!(!TrayProjection::settings_available_for(None));
        assert!(!TrayProjection::settings_available_for(Some("kcmshell6")));
        assert!(TrayProjection::settings_available_for(Some(
            "/run/current-system/sw/bin/kcmshell6"
        )));
    }

    #[test]
    fn known_disabled_snapshot_keeps_toggle_and_default_state() {
        // enabled=false is known state, not missing: status reads
        // Disabled while current/default rows stay enabled from the
        // fresh snapshot (unlike the missing-snapshot case below).
        let menu = projection_paired(false, false, false, Instant::now()).menu();
        assert_eq!(
            layout_rows(&menu),
            vec![
                (
                    MENU_ID_STATUS,
                    "Disabled".to_owned(),
                    false,
                    None,
                    None,
                    Some(true),
                ),
                (
                    MENU_ID_TILE_TOGGLE,
                    "Tile current workspace".to_owned(),
                    true,
                    Some(0),
                    Some("checkmark".to_owned()),
                    Some(true),
                ),
                (
                    MENU_ID_DEFAULT,
                    "New workspaces: Floating".to_owned(),
                    true,
                    None,
                    None,
                    Some(true),
                ),
                (
                    101,
                    "Workspace 1".to_owned(),
                    true,
                    Some(1),
                    Some("checkmark".to_owned()),
                    Some(true),
                ),
                (
                    103,
                    "Workspace 2 (spare)".to_owned(),
                    false,
                    Some(0),
                    Some("checkmark".to_owned()),
                    Some(true),
                ),
                (
                    104,
                    "Workspace 3 (occupancy unknown)".to_owned(),
                    true,
                    Some(0),
                    Some("checkmark".to_owned()),
                    Some(true),
                ),
                (
                    MENU_ID_SETTINGS,
                    "Settings...".to_owned(),
                    TrayProjection::settings_available_for(SETTINGS_EXECUTABLE),
                    None,
                    None,
                    Some(true),
                ),
            ]
        );
        let children = child_rows(&menu, MENU_ID_DEFAULT);
        assert_eq!(row_by_id(&children, MENU_ID_DEFAULT_TILED).3, Some(0));
        assert_eq!(row_by_id(&children, MENU_ID_DEFAULT_FLOATING).3, Some(1));
    }

    #[test]
    fn menu_state_reflects_fresh_snapshot_tiled_and_default() {
        let tiled = projection_paired(true, true, false, Instant::now());
        let rows = layout_rows(&tiled.menu());
        assert_eq!(row_by_id(&rows, MENU_ID_TILE_TOGGLE).3, Some(1));
        assert_eq!(
            row_by_id(&rows, MENU_ID_DEFAULT).1,
            "New workspaces: Floating"
        );
        let children = child_rows(&tiled.menu(), MENU_ID_DEFAULT);
        assert_eq!(row_by_id(&children, MENU_ID_DEFAULT_TILED).3, Some(0));
        assert_eq!(row_by_id(&children, MENU_ID_DEFAULT_FLOATING).3, Some(1));

        let floating = projection_paired(true, false, true, Instant::now());
        let rows = layout_rows(&floating.menu());
        assert_eq!(row_by_id(&rows, MENU_ID_TILE_TOGGLE).3, Some(0));
        assert_eq!(row_by_id(&rows, MENU_ID_DEFAULT).1, "New workspaces: Tiled");
        let children = child_rows(&floating.menu(), MENU_ID_DEFAULT);
        assert_eq!(row_by_id(&children, MENU_ID_DEFAULT_TILED).3, Some(1));
        assert_eq!(row_by_id(&children, MENU_ID_DEFAULT_FLOATING).3, Some(0));
    }

    #[test]
    fn missing_snapshot_disables_toggle_and_radios_but_keeps_settings() {
        let stale = TrayProjection::new(
            {
                let state = Arc::new(Mutex::new(TrayState::default()));
                state.lock().unwrap().owner_changed(Some(":kwin"));
                state
            },
            Instant::now(),
        );
        // Unknown status renders the shared fallback; stateful rows are
        // disabled and unchecked. Settings stays present, enabled only
        // per the baked-launcher predicate, independent of snapshot.
        assert_eq!(
            layout_rows(&stale.menu()),
            vec![
                (
                    MENU_ID_STATUS,
                    "Status unavailable".to_owned(),
                    false,
                    None,
                    None,
                    Some(true),
                ),
                (
                    MENU_ID_TILE_TOGGLE,
                    "Tile current workspace".to_owned(),
                    false,
                    Some(0),
                    Some("checkmark".to_owned()),
                    Some(true),
                ),
                (
                    MENU_ID_DEFAULT,
                    "New workspaces".to_owned(),
                    false,
                    None,
                    None,
                    Some(true),
                ),
                (
                    MENU_ID_SETTINGS,
                    "Settings...".to_owned(),
                    TrayProjection::settings_available_for(SETTINGS_EXECUTABLE),
                    None,
                    None,
                    Some(true),
                ),
            ]
        );
        assert!(
            child_rows(&stale.menu(), MENU_ID_DEFAULT).is_empty(),
            "unknown default carries no submenu children"
        );

        let absent = projection_full(None, None, None, Instant::now());
        assert!(!row_by_id(&layout_rows(&absent.menu()), MENU_ID_TILE_TOGGLE).2);

        // Invalidated after publish: same unknown rendering, never the
        // last snapshot's checks or enabled rows.
        let state = Arc::new(Mutex::new(TrayState::default()));
        {
            let mut guard = state.lock().unwrap();
            guard.owner_changed(Some(":kwin"));
            guard
                .publish_snapshot(
                    crate::tray_endpoint::TRAY_SCHEMA,
                    "generation".to_owned(),
                    0,
                    true,
                    "out-a".to_owned(),
                    "ws-1".to_owned(),
                    true,
                    true,
                    "null".to_owned(),
                    0,
                )
                .unwrap();
            guard.owner_changed(None);
        }
        let invalidated = TrayProjection::new(state, Instant::now());
        assert_eq!(invalidated.status(), "NeedsAttention");
        let rows = layout_rows(&invalidated.menu());
        assert_eq!(row_by_id(&rows, MENU_ID_STATUS).1, "Status unavailable");
        assert!(!row_by_id(&rows, MENU_ID_TILE_TOGGLE).2);
        assert_eq!(row_by_id(&rows, MENU_ID_TILE_TOGGLE).3, Some(0));
        assert!(!row_by_id(&rows, MENU_ID_DEFAULT).2);
        assert_eq!(row_by_id(&rows, MENU_ID_DEFAULT).1, "New workspaces");
        assert!(child_rows(&invalidated.menu(), MENU_ID_DEFAULT).is_empty());
    }

    #[test]
    fn get_layout_reports_the_current_layout_updated_revision() {
        let menu = projection(Some(true), Instant::now()).menu();
        assert_eq!(menu.get_layout(0, -1, Vec::new()).unwrap().0, 0);

        let revision = menu.projection.next_menu_revision();
        assert_eq!(revision, 1);
        assert_eq!(menu.get_layout(0, -1, Vec::new()).unwrap().0, revision);
    }

    #[test]
    fn title_uses_the_sni_status_labels() {
        for (enabled, label) in [
            (Some(true), "Enabled"),
            (Some(false), "Disabled"),
            (None, "Unavailable"),
        ] {
            let projection = projection(enabled, Instant::now());
            assert_eq!(
                projection.status_notifier_item().title(),
                format!("OmniTiler - {label}")
            );
            assert_eq!(projection.status_label(), label);
        }
    }

    #[test]
    fn settings_click_storm_launches_only_once_while_process_is_running() {
        #[derive(Default)]
        struct FakeProcess;

        let mut process = None;
        let mut launches = 0;
        for index in 0..64 {
            let outcome = launch_settings_if_idle(
                &mut process,
                |_process: &mut FakeProcess| Ok::<Option<()>, io::Error>(None),
                || {
                    launches += 1;
                    Ok::<_, io::Error>(FakeProcess)
                },
            )
            .unwrap();
            if index == 0 {
                assert_eq!(outcome, SettingsLaunchOutcome::Launched);
            } else {
                assert_eq!(outcome, SettingsLaunchOutcome::AlreadyOpen);
            }
        }

        assert_eq!(launches, 1);
        assert!(process.is_some());
    }

    #[test]
    fn settings_launch_idle_reports_check_and_spawn_failures() {
        #[derive(Default)]
        struct FakeProcess;

        let mut process: Option<FakeProcess> = Some(FakeProcess);
        let check = launch_settings_if_idle(
            &mut process,
            |_| Err::<Option<()>, io::Error>(io::Error::other("check boom")),
            || Ok::<_, io::Error>(FakeProcess),
        );
        assert!(matches!(check, Err(SettingsLaunchError::Check(_))));

        let mut process: Option<FakeProcess> = None;
        let spawn = launch_settings_if_idle(
            &mut process,
            |_: &mut FakeProcess| Ok::<Option<()>, io::Error>(Some(())),
            || Err::<FakeProcess, io::Error>(io::Error::other("spawn boom")),
        );
        assert!(matches!(spawn, Err(SettingsLaunchError::Spawn(_))));
        assert!(process.is_none());
    }

    #[test]
    fn settings_outcome_lines_are_bounded_without_identity() {
        for outcome in [
            "launched",
            "already-open",
            "unavailable",
            "spawn-failed",
            "check-failed",
        ] {
            assert_eq!(
                settings_outcome_line(outcome),
                format!(
                    "omnitiler:route-diag component=tray-endpoint stage=settings event=open outcome={outcome}"
                )
            );
        }
        for line in [
            settings_outcome_line("launched"),
            settings_outcome_line("already-open"),
            settings_outcome_line("unavailable"),
            settings_outcome_line("spawn-failed"),
            settings_outcome_line("check-failed"),
        ] {
            assert!(!line.contains('\n'));
            assert!(!line.contains('/'));
            assert!(!line.contains("kcmshell"));
        }
    }

    #[test]
    fn launch_settings_without_launcher_reports_unavailable() {
        let made = projection(Some(true), Instant::now());
        let mut emitted = None;
        let result = made.launch_settings_with(None, |line| {
            emitted = Some(line.to_owned());
        });
        match result {
            Err(zbus::fdo::Error::Failed(message)) => {
                assert!(message.contains("Settings launcher is unavailable"));
            }
            other => panic!("expected unavailable Failed, got {other:?}"),
        }
        assert_eq!(
            emitted.as_deref(),
            Some(settings_outcome_line("unavailable").as_str())
        );
    }

    #[test]
    fn settings_command_requires_nix_baked_absolute_launcher() {
        assert!(settings_command_for(None).is_none());
        assert!(settings_command_for(Some("kcmshell6")).is_none());
        assert!(settings_command_for(Some("relative/kcmshell6")).is_none());

        let mut absolute = settings_command_for(Some("/run/current-system/sw/bin/kcmshell6"))
            .expect("absolute baked launcher builds a command");
        let command = absolute.env("PATH", "/tmp/hostile");
        assert_eq!(
            command.get_program(),
            std::path::Path::new("/run/current-system/sw/bin/kcmshell6")
        );
        assert_eq!(command.get_args().collect::<Vec<_>>(), [SETTINGS_MODULE]);

        match SETTINGS_EXECUTABLE.filter(|path| std::path::Path::new(path).is_absolute()) {
            Some(path) => {
                let mut baked =
                    settings_command_for(SETTINGS_EXECUTABLE).expect("baked launcher is usable");
                assert_eq!(baked.get_program(), std::path::Path::new(path));
                let command = baked.env("PATH", "/tmp/hostile");
                assert_eq!(command.get_args().collect::<Vec<_>>(), [SETTINGS_MODULE]);
            }
            None => {
                assert!(settings_command_for(SETTINGS_EXECUTABLE).is_none());
                let made = projection(Some(true), Instant::now());
                assert!(made.launch_settings().is_err());
            }
        }
    }

    #[test]
    fn dbus_menu_status_matches_the_dynamic_sni_state() {
        assert_eq!(menu_status("Active"), "normal");
        assert_eq!(menu_status("Passive"), "normal");
        assert_eq!(menu_status("NeedsAttention"), "notice");
    }

    #[test]
    fn icon_name_is_project_owned_with_logo_pixmap() {
        let item = projection(Some(true), Instant::now()).status_notifier_item();
        assert_eq!(item.icon_name(), ICON_NAME);
        assert_eq!(ICON_NAME, "omnitiler");
        let pixmap = item.icon_pixmap();
        assert_eq!(pixmap.len(), 1);
        assert_eq!(pixmap[0].0, ICON_PIXMAP_WIDTH);
        assert_eq!(pixmap[0].1, ICON_PIXMAP_HEIGHT);
        const _: () = assert!(ICON_PIXMAP_WIDTH > 0 && ICON_PIXMAP_HEIGHT > 0);
        assert_eq!(
            pixmap[0].2.len(),
            4 * ICON_PIXMAP_WIDTH as usize * ICON_PIXMAP_HEIGHT as usize
        );
        assert!(
            pixmap[0]
                .2
                .as_chunks::<4>()
                .0
                .iter()
                .zip(LOGO_RGBA_32.as_chunks::<4>().0)
                .all(|(argb, rgba)| *argb == [rgba[3], rgba[0], rgba[1], rgba[2]])
        );
        assert_eq!(
            <Vec<(i32, i32, Vec<u8>)> as Type>::SIGNATURE.to_string(),
            "a(iiay)"
        );
    }

    #[test]
    fn icon_pixmap_argb_conversion_preserves_alpha() {
        // One multi-pixel fixture: opaque, partial-alpha and
        // transparent pixels all reorder alpha-first, values untouched.
        assert_eq!(
            rgba_to_sni_argb(&[
                0x11, 0x22, 0x33, 0x44, 0, 210, 255, 36, 10, 20, 30, 0, 255, 128, 64, 255,
            ]),
            [
                0x44, 0x11, 0x22, 0x33, 36, 0, 210, 255, 0, 10, 20, 30, 255, 255, 128, 64
            ]
        );
    }

    #[test]
    fn tooltip_carries_project_name_and_status_label() {
        for (enabled, label) in [
            (Some(true), "Enabled"),
            (Some(false), "Disabled"),
            (None, "Unavailable"),
        ] {
            let item = projection(enabled, Instant::now()).status_notifier_item();
            let tooltip = item.tool_tip();
            assert_eq!(tooltip.0, ICON_NAME);
            assert_eq!(tooltip.1, icon_pixmap());
            assert!(!tooltip.1.is_empty());
            assert_eq!(tooltip.2, TOOLTIP_TITLE);
            assert_eq!(tooltip.2, "OmniTiler");
            assert_eq!(tooltip.3, label);
        }
    }

    #[test]
    fn status_change_properties_include_status_title_icon_and_tooltip() {
        for (enabled, status, label) in [
            (Some(true), "Active", "Enabled"),
            (Some(false), "Passive", "Disabled"),
            (None, "NeedsAttention", "Unavailable"),
        ] {
            let made = projection(enabled, Instant::now());
            let changed = made.sni_changed(status, false);
            assert_eq!(
                changed["Status"].downcast_ref::<String>().ok(),
                Some(status.to_owned())
            );
            assert_eq!(
                changed["Title"].downcast_ref::<String>().ok(),
                Some(format!("OmniTiler - {label}"))
            );
            assert_eq!(
                changed["IconName"].downcast_ref::<String>().ok(),
                Some(ICON_NAME.to_owned())
            );
            assert_eq!(
                changed["OverlayIconName"].downcast_ref::<String>().ok(),
                Some(String::new()),
                "no conflict means no overlay"
            );
            let tooltip = changed.get("ToolTip").expect("ToolTip is signalled");
            assert_eq!(tooltip.value_signature().to_string(), "(sa(iiay)ss)");
            let decoded: ToolTip = tooltip.downcast_ref().expect("ToolTip decodes");
            assert_eq!(decoded.0, ICON_NAME);
            assert_eq!(decoded.1, icon_pixmap());
            assert!(!decoded.1.is_empty());
            assert_eq!(decoded.2, TOOLTIP_TITLE);
            assert_eq!(decoded.3, label);
            let signal = zbus::message::Message::signal(
                STATUS_NOTIFIER_ITEM_OBJECT,
                DBUS_PROPERTIES_INTERFACE,
                PROPERTIES_CHANGED_SIGNAL,
            )
            .unwrap()
            .build(&(
                STATUS_NOTIFIER_ITEM_INTERFACE,
                changed,
                Vec::<String>::new(),
            ))
            .unwrap();
            assert_eq!(signal.body().signature().to_string(), "(sa{sv}as)");
        }
    }

    #[test]
    fn menu_events_accept_toggle_default_and_settings_only() {
        assert!(is_menu_event(MENU_ID_SETTINGS, "clicked"));
        assert!(is_menu_event(MENU_ID_CONFLICT, "clicked"));
        assert!(is_menu_event(MENU_ID_TILE_TOGGLE, "clicked"));
        assert!(is_menu_event(MENU_ID_DEFAULT_TILED, "clicked"));
        assert!(is_menu_event(MENU_ID_DEFAULT_FLOATING, "clicked"));
        assert!(!is_menu_event(MENU_ID_STATUS, "clicked"));
        assert!(!is_menu_event(4, "clicked"));
        assert!(!is_menu_event(0, "clicked"));
        assert!(!is_menu_event(MENU_ID_SETTINGS, "pressed"));
        assert!(!is_menu_event(MENU_ID_CONFLICT, "pressed"));
        assert!(!is_menu_event(MENU_ID_SETTINGS, ""));
        let menu = projection(Some(true), Instant::now()).menu();
        assert!(zbus::block_on(menu.dispatch_event(MENU_ID_STATUS, "clicked", None)).is_ok());
        assert!(zbus::block_on(menu.dispatch_event(4, "clicked", None)).is_ok());
        assert!(menu.get_layout(4, -1, Vec::new()).is_err());
        for id in [MENU_ID_SEPARATOR_CURRENT, MENU_ID_SEPARATOR_SETTINGS] {
            assert!(!is_menu_event(id, "clicked"));
            assert!(zbus::block_on(menu.dispatch_event(id, "clicked", None)).is_ok());
        }
        assert!(zbus::block_on(menu.dispatch_event(MENU_ID_SETTINGS, "pressed", None)).is_ok());
        assert!(menu.get_layout(99, -1, Vec::new()).is_err());
    }

    #[test]
    fn sni_activation_is_menu_noop_and_item_is_menu() {
        let made = projection(Some(true), Instant::now());
        let item = made.status_notifier_item();
        assert!(item.item_is_menu());
        // Left-click opens the menu via ItemIsMenu; Activate never launches
        // Settings (the Settings row does).
        assert!(item.activate(0, 0).is_ok());
    }

    #[test]
    fn toggle_click_queues_explicit_toggle_without_optimistic_flip() {
        let (state, made) = roster_projection(0, &sample_roster("7"));
        let request = made
            .current_toggle_request()
            .expect("fresh menu-current workspace resolves");
        assert_eq!(
            request,
            WorkspaceToggleRequest {
                generation: "gen-1".to_owned(),
                out: "out-a".to_owned(),
                ws: "wl-1".to_owned(),
            }
        );
        let parsed: serde_json::Value =
            serde_json::from_str(&made.workspace_toggle_envelope(&request)).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({
                "v": 4,
                "gen": "gen-1",
                "client": "omnitiler-kde-tray",
                "clientCmd": "1",
                "command": {"op": "toggle-workspace-tiling", "out": "out-a", "ws": "wl-1"}
            })
        );
        let sent = Arc::new(Mutex::new(Vec::<String>::new()));
        let record = Arc::clone(&sent);
        let result = zbus::block_on(made.request_toggle_with(request.clone(), move |envelope| {
            let record = Arc::clone(&record);
            async move {
                record.lock().unwrap().push(envelope);
                Ok(
                    r#"{"v":4,"gen":"gen-1","outcome":"queued","kind":"command","message":""}"#
                        .to_owned(),
                )
            }
        }));
        assert!(result.is_ok());
        assert_eq!(sent.lock().unwrap().len(), 1);
        // No optimistic toggling: the fresh snapshot still projects tiled.
        assert_eq!(
            row_by_id(&layout_rows(&made.menu()), MENU_ID_TILE_TOGGLE).3,
            Some(1)
        );
        let view = state.lock().unwrap().view(0);
        assert!(view.current);
    }

    #[test]
    fn toggle_click_refuses_stale_and_missing_pair_without_sending() {
        // No snapshot at all.
        let empty_state = Arc::new(Mutex::new(TrayState::default()));
        empty_state.lock().unwrap().owner_changed(Some(":kwin"));
        let empty = TrayProjection::new(Arc::clone(&empty_state), Instant::now());
        assert_eq!(empty.current_toggle_request(), None);

        // Fresh scope but no roster (no output can be resolved).
        let plain = projection_full(Some(true), Some(true), Some(true), Instant::now());
        assert_eq!(plain.current_toggle_request(), None);

        // Roster present: an existing but non-active row still queues -
        // the producer snapshot owns what is current, and the accepted
        // roster may lag the screen switch. A missing pair refuses.
        let (state, made) = roster_projection(0, &sample_roster("1"));
        assert!(made.current_toggle_request().is_some());
        for (revision, scope) in [(1, "wl-2"), (2, "wl-unknown")] {
            state
                .lock()
                .unwrap()
                .publish_snapshot(
                    crate::tray_endpoint::TRAY_SCHEMA,
                    "generation".to_owned(),
                    revision,
                    true,
                    "out-a".to_owned(),
                    scope.to_owned(),
                    true,
                    true,
                    roster_wire_json(&sample_roster("1")),
                    0,
                )
                .unwrap();
            if scope == "wl-2" {
                assert_eq!(
                    made.current_toggle_request(),
                    Some(WorkspaceToggleRequest {
                        generation: "gen-1".to_owned(),
                        out: "out-a".to_owned(),
                        ws: "wl-2".to_owned(),
                    }),
                    "existing non-active pair queues"
                );
            } else {
                assert_eq!(made.current_toggle_request(), None, "scope {scope}");
            }
        }
        // Missing output refuses even when the workspace id exists on
        // another output.
        state
            .lock()
            .unwrap()
            .publish_snapshot(
                crate::tray_endpoint::TRAY_SCHEMA,
                "generation".to_owned(),
                3,
                true,
                "out-unknown".to_owned(),
                "wl-1".to_owned(),
                true,
                true,
                roster_wire_json(&sample_roster("1")),
                0,
            )
            .unwrap();
        assert_eq!(
            made.current_toggle_request(),
            None,
            "missing output refuses"
        );

        // A fresh resolvable click without a serving connection refuses
        // on transport rather than guessing a connection.
        let (_, made) = roster_projection(0, &sample_roster("1"));
        let menu = made.menu();
        assert!(menu.get_layout(0, -1, Vec::new()).is_ok());
        let error =
            zbus::block_on(menu.dispatch_event(MENU_ID_TILE_TOGGLE, "clicked", None)).unwrap_err();
        assert!(
            format!("{error:?}").contains("transport"),
            "no serving connection refuses without sending, got: {error:?}"
        );
    }

    #[test]
    fn toggle_rejected_foreign_and_transport_replies_refuse() {
        let (_, made) = roster_projection(0, &sample_roster("7"));
        let request = made.current_toggle_request().unwrap();
        let rejected = zbus::block_on(made.request_toggle_with(request.clone(), |_| async {
            Ok(
                r#"{"v":4,"gen":"gen-1","outcome":"rejected","kind":"command","message":"no"}"#
                    .to_owned(),
            )
        }));
        assert!(rejected.is_err());
        let foreign = zbus::block_on(made.request_toggle_with(request.clone(), |_| async {
            Ok(
                r#"{"v":4,"gen":"gen-2","outcome":"queued","kind":"command","message":""}"#
                    .to_owned(),
            )
        }));
        assert!(foreign.is_err(), "foreign-generation reply refuses");
        let transport = zbus::block_on(made.request_toggle_with(request, |_| async {
            Err::<String, zbus::Error>(zbus::fdo::Error::Failed("unavailable".to_owned()).into())
        }));
        assert!(transport.is_err());
    }

    #[test]
    fn shared_toggle_carries_exact_current_output_and_decodes() {
        // Shared mode: the same logical ws is shown on both displays
        // under one common id. The snapshot carries the exact current
        // output (out-b, shown floating); the toggle must address
        // out-b, never the first matching roster row (out-a), and the
        // real core converges both entries tiled.
        use tiler_core::directional::{OutputId, WindowId, WorkspaceId};
        use tiler_core::geometry::Rect;
        use tiler_core::size_hints::WindowSizeHints;
        use tiler_core::world_engine::{WorldEngine, WorldOutcome};
        use tiler_core::world_report::{
            PresentationIngressV4, PresentationRowV4, ScreenReport, TilingMode,
            WORLD_CONTRACT_VERSION, WindowFact, WorldCommand, WorldReportV4,
        };

        fn rect(x: i32) -> Rect {
            Rect {
                x,
                y: 0,
                w: 800,
                h: 600,
            }
        }
        fn screen(output: &str, x: i32) -> ScreenReport {
            ScreenReport {
                output: OutputId(output.to_owned()),
                full_rect: Some(rect(x)),
                work_area: Some(Rect {
                    x,
                    y: 0,
                    w: 800,
                    h: 560,
                }),
                complete: true,
                scale: 1.0,
                identity: tiler_core::world_report::OutputIdentity::unknown(),
            }
        }
        fn fact(window: &str, output: &str, x: i32) -> WindowFact {
            WindowFact {
                window: WindowId(window.to_owned()),
                output: Some(OutputId(output.to_owned())),
                rect: Some(Rect {
                    x,
                    y: 0,
                    w: 40,
                    h: 90,
                }),
                fullscreen: Some(false),
                maximized: Some(false),
                sticky: Some(false),
                hints: Some(WindowSizeHints::none()),
                minimized: Some(false),
                native_workspace: tiler_core::world_report::NativeWorkspaceFact::Omitted,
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
            command_seq: Option<u64>,
            command: Option<WorldCommand>,
            screens: Vec<ScreenReport>,
            windows: Vec<WindowFact>,
        ) -> WorldReportV4 {
            WorldReportV4 {
                contract_version: WORLD_CONTRACT_VERSION,
                adapter_incarnation: "adapter-1".to_owned(),
                core_generation: "gen-1".to_owned(),
                observation_seq: seq,
                request_seq: seq,
                request_id: format!("req-{seq}"),
                command_seq,
                command,
                screens,
                held_screens: Vec::new(),
                windows,
                held_windows: Vec::new(),
                closed: Vec::new(),
                native: vec![],
                held_native: Vec::new(),
                cursor: None,
                cursor_hit: None,
                focused_global: String::new(),
                foreground_known: false,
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
                held_attempts: Vec::new(),
                state_attempts: Vec::new(),
                creation_attempts: Vec::new(),
                visibility_attempts: Vec::new(),
                focus_changes: None,
                focus_feedback: Vec::new(),
                presentation: PresentationRowV4::Valid(PresentationIngressV4 {
                    foreground: String::new(),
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
        fn accepted(
            engine: &mut WorldEngine,
            report: &WorldReportV4,
        ) -> tiler_core::world_report::WorldReplyV4 {
            let gate = tiler_protocol::world_admission::ProtocolAdmissionGate::new();
            match engine
                .handle_report_with_gate_and_prepare(report, &[], &gate, |_| {
                    Ok::<(), std::convert::Infallible>(())
                })
                .unwrap_or_else(|e| match e {})
                .outcome
            {
                WorldOutcome::Accepted(reply) => reply,
                other => panic!("expected accepted, got {other:?}"),
            }
        }

        // Real core bootstrap in Shared mode (seeded through the same
        // initial-settings lane the core's own mode tests use): one
        // logical id rings on both outputs (PerOutput mints distinct
        // ids). Divergent per-output modes under that id are not
        // seedable through production ingress: Shared set/toggle fans
        // out to every (output, id) key, and a joining display's entry
        // inherits the sibling mode at creation, so the entries cannot
        // diverge. The preimage here is therefore unified floating
        // (stored via out-b alone, inherited by out-a on hotplug); the
        // exact-pair value is that the tray snapshot carries out-b's
        // shown floating mode and addresses out-b, after which core
        // converges both entries tiled.
        let both_screens = || vec![screen("out-a", 0), screen("out-b", 1920)];
        let both_windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 1920)];
        let mut engine = WorldEngine::new_test_bound_with_initial_settings(
            "gen-1",
            "adapter-1",
            tiler_core::connection::HostCapabilities {
                native_sticky: true,
                maximize: true,
                ..Default::default()
            },
            vec![(
                "mode".to_owned(),
                tiler_core::connection::RawSettingValue::String("shared".to_owned()),
            )],
        )
        .expect("generation");
        let first = accepted(
            &mut engine,
            &report(
                1,
                None,
                None,
                vec![screen("out-b", 1920)],
                vec![fact("win-b", "out-b", 1920)],
            ),
        );
        let ws_b = first
            .workspaces
            .iter()
            .find(|row| row.output.0 == "out-b")
            .map(|row| row.id.clone())
            .expect("out-b workspace");
        accepted(
            &mut engine,
            &report(
                2,
                Some(11),
                Some(WorldCommand::SetWorkspaceTiling {
                    output: OutputId("out-b".to_owned()),
                    workspace: WorkspaceId(ws_b.clone()),
                    tiled: false,
                }),
                vec![screen("out-b", 1920)],
                vec![fact("win-b", "out-b", 1920)],
            ),
        );
        assert_eq!(engine.logical_tiling("out-b", &ws_b), TilingMode::Floating);
        let joined = accepted(
            &mut engine,
            &report(3, None, None, both_screens(), both_windows()),
        );
        let ws_a = joined
            .workspaces
            .iter()
            .find(|row| row.output.0 == "out-a")
            .map(|row| row.id.clone())
            .expect("output workspace");
        assert_eq!(ws_a, ws_b, "shared mode mints one common logical id");
        assert_eq!(
            engine.logical_tiling("out-a", &ws_a),
            TilingMode::Floating,
            "preimage: out-a inherited floating on hotplug"
        );
        assert_eq!(
            engine.logical_tiling("out-b", &ws_b),
            TilingMode::Floating,
            "preimage: out-b stored floating"
        );

        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        let row = |id: &str| RosterWorkspace {
            id: id.to_owned(),
            ordinal: 1,
            active: true,
            spare: false,
            selectable: true,
            occupancy_unknown: false,
        };
        let roster = crate::tray_endpoint::Roster {
            generation: "gen-1".to_owned(),
            revision: "7".to_owned(),
            outputs: vec![
                RosterOutput {
                    key: "out-a".to_owned(),
                    origin: Some((0, 0)),
                    primary: true,
                    workspaces: vec![row(&ws_a)],
                },
                RosterOutput {
                    key: "out-b".to_owned(),
                    origin: Some((1920, 0)),
                    primary: false,
                    workspaces: vec![row(&ws_b)],
                },
            ],
        };
        state
            .lock()
            .unwrap()
            .publish_snapshot(
                crate::tray_endpoint::TRAY_SCHEMA,
                "generation".to_owned(),
                0,
                true,
                "out-b".to_owned(),
                ws_b.clone(),
                false,
                true,
                roster_wire_json(&roster),
                0,
            )
            .unwrap();
        let made = TrayProjection::new(Arc::clone(&state), Instant::now());
        let request = made
            .current_toggle_request()
            .expect("current output pair resolves in shared mode");
        assert_eq!(
            request,
            WorkspaceToggleRequest {
                generation: "gen-1".to_owned(),
                out: "out-b".to_owned(),
                ws: ws_b.clone(),
            }
        );
        // The exact menu row is invocable: enabled, unchecked (floating).
        let rows = layout_rows(&made.menu());
        assert!(row_by_id(&rows, MENU_ID_TILE_TOGGLE).2, "toggle enabled");
        assert_eq!(row_by_id(&rows, MENU_ID_TILE_TOGGLE).3, Some(0));
        // Real protocol decode of the queued command: explicit pair.
        let envelope: serde_json::Value =
            serde_json::from_str(&made.workspace_toggle_envelope(&request)).unwrap();
        let decoded = tiler_protocol::world_protocol::decode_command_value_v4(&envelope["command"])
            .expect("toggle command decodes");
        assert!(matches!(
            decoded,
            WorldCommand::ToggleWorkspaceTiling { .. }
        ));
        match &decoded {
            WorldCommand::ToggleWorkspaceTiling { output, workspace } => {
                assert_eq!(output.0, "out-b");
                assert_eq!(workspace.0, ws_b);
            }
            _ => unreachable!(),
        }
        // Real core execution of the decoded command: the addressed
        // out-b toggle flips floating -> tiled and shared fan-out
        // converges both entries tiled.
        accepted(
            &mut engine,
            &report(4, Some(12), Some(decoded), both_screens(), both_windows()),
        );
        assert_eq!(
            engine.logical_tiling("out-b", &ws_b),
            TilingMode::Tiled,
            "exact out-b toggle flips floating to tiled in the core"
        );
        assert_eq!(
            engine.logical_tiling("out-a", &ws_a),
            TilingMode::Tiled,
            "shared fan-out converges out-a tiled"
        );
    }

    #[test]
    fn toggle_refuses_empty_current_output_without_sending() {
        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        state
            .lock()
            .unwrap()
            .publish_snapshot(
                crate::tray_endpoint::TRAY_SCHEMA,
                "generation".to_owned(),
                0,
                true,
                "".to_owned(),
                "wl-1".to_owned(),
                true,
                true,
                roster_wire_json(&sample_roster("1")),
                0,
            )
            .unwrap();
        let made = TrayProjection::new(Arc::clone(&state), Instant::now());
        assert_eq!(made.current_toggle_request(), None);
        let rows = layout_rows(&made.menu());
        assert!(!row_by_id(&rows, MENU_ID_TILE_TOGGLE).2, "row disabled");
        let menu = made.menu();
        let error =
            zbus::block_on(menu.dispatch_event(MENU_ID_TILE_TOGGLE, "clicked", None)).unwrap_err();
        assert!(
            format!("{error:?}").contains("stale"),
            "empty out refuses stale before any send, got: {error:?}"
        );
    }

    #[test]
    fn old_snapshot_schema_is_refused() {
        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        let result = state.lock().unwrap().publish_snapshot(
            3,
            "generation".to_owned(),
            0,
            true,
            "out-a".to_owned(),
            "wl-1".to_owned(),
            true,
            true,
            "null".to_owned(),
            0,
        );
        assert!(matches!(
            result,
            Err(crate::tray_endpoint::TrayError::InvalidSnapshot(_))
        ));
    }

    #[test]
    fn output_only_change_changes_menu_fingerprint() {
        let (state, made) = roster_projection(0, &sample_roster("1"));
        let before = made.menu_fingerprint().expect("fresh fingerprint");
        state
            .lock()
            .unwrap()
            .publish_snapshot(
                crate::tray_endpoint::TRAY_SCHEMA,
                "generation".to_owned(),
                1,
                true,
                "out-b".to_owned(),
                "wl-1".to_owned(),
                true,
                true,
                roster_wire_json(&sample_roster("1")),
                0,
            )
            .unwrap();
        let after = made.menu_fingerprint().expect("fresh fingerprint");
        assert_ne!(before, after, "output-only change must drive a menu signal");
    }

    #[test]
    fn persistence_call_shapes_use_fixed_contracts() {
        assert_eq!(
            kwriteconfig_argv_for("kwriteconfig6", true),
            vec![
                "kwriteconfig6".to_owned(),
                "--file".to_owned(),
                "kwinrc".to_owned(),
                "--group".to_owned(),
                "Script-omnitiler-kwin".to_owned(),
                "--key".to_owned(),
                "defaultTiled".to_owned(),
                "true".to_owned(),
            ]
        );
        assert_eq!(
            kwriteconfig_argv_for("kwriteconfig6", false)
                .last()
                .map(String::as_str),
            Some("false")
        );
        assert_eq!(KWIN_RECONFIGURE_SERVICE, "org.kde.KWin");
        assert_eq!(KWIN_RECONFIGURE_PATH, "/KWin");
        assert_eq!(KWIN_RECONFIGURE_IFACE, "org.kde.KWin");
        assert_eq!(KWIN_RECONFIGURE_METHOD, "reconfigure");
    }

    #[test]
    fn default_click_persists_without_optimistic_flip() {
        let made = projection_full(Some(true), Some(true), Some(true), Instant::now());
        let mut seen = None;
        let mut lines = Vec::new();
        let result = made.request_default_with(
            false,
            |value| {
                seen = Some(value);
                (Ok(()), Ok(()))
            },
            |line| lines.push(line.to_owned()),
        );
        assert!(result.is_ok());
        assert_eq!(seen, Some(false));
        assert!(lines.iter().any(|line| line.contains("stage=persist")
            && line.contains("outcome=intent")
            && line.contains("defaultTiled=false")));
        assert!(lines.iter().any(|line| line.contains("outcome=written")));
        assert!(lines.iter().any(|line| line.contains("sent-unconfirmed")));
        for line in &lines {
            assert!(!line.contains("ws-1"));
            assert!(!line.contains('\n'));
        }
        // No optimistic radio flip: the snapshot still projects default true.
        assert_eq!(
            row_by_id(
                &child_rows(&made.menu(), MENU_ID_DEFAULT),
                MENU_ID_DEFAULT_TILED
            )
            .3,
            Some(1)
        );
    }

    #[test]
    fn stale_default_click_refuses_without_persisting() {
        // `request_default_with` is the production seam: `event` routes
        // both default ids through `request_default`, which delegates
        // here with `persist_default_tiled`. Injecting persistence
        // keeps the fake above the real writer/reconfigure.
        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        publish_fresh(&state, 0, "ws-1", true, true);
        let made = TrayProjection::new(Arc::clone(&state), Instant::now());
        assert!(made.menu().get_layout(0, -1, Vec::new()).is_ok());
        state.lock().unwrap().owner_changed(None);
        for default_tiled in [true, false] {
            let mut persisted = None;
            let mut lines = Vec::new();
            let result = made.request_default_with(
                default_tiled,
                |value| {
                    persisted = Some(value);
                    (Ok(()), Ok(()))
                },
                |line| lines.push(line.to_owned()),
            );
            assert!(result.is_err());
            assert_eq!(persisted, None);
            assert_eq!(lines.len(), 1);
            assert!(lines[0].contains("outcome=stale-refused"));
        }
    }

    #[test]
    fn get_layout_orders_separators_before_current_and_settings() {
        let menu = projection_full(Some(true), Some(true), Some(true), Instant::now()).menu();
        let (_, layout) = menu.get_layout(0, -1, Vec::new()).unwrap();
        let ids = child_ids(&layout);
        assert_eq!(ids.len(), 6);
        assert_eq!(ids[0], MENU_ID_STATUS);
        assert_eq!(ids[2], MENU_ID_TILE_TOGGLE);
        assert_eq!(ids[3], MENU_ID_DEFAULT);
        assert_eq!(ids[5], MENU_ID_SETTINGS);
        // Separators carry unique dynamic ids (retired 8/9 never render);
        // each resolves only to itself through GetLayout.
        let separator_ids = [ids[1], ids[4]];
        assert!(separator_ids.iter().all(|id| *id >= FIRST_DYNAMIC_MENU_ID));
        assert_ne!(separator_ids[0], separator_ids[1]);
        for id in [MENU_ID_SEPARATOR_CURRENT, MENU_ID_SEPARATOR_SETTINGS] {
            assert!(menu.get_layout(id, -1, Vec::new()).is_err());
        }
        for id in separator_ids {
            let (_, separator) = menu.get_layout(id, -1, Vec::new()).unwrap();
            assert_eq!(separator.id, id);
            assert!(separator.children.is_empty());
            assert_eq!(
                separator
                    .properties
                    .get("type")
                    .and_then(|value| value.downcast_ref::<String>().ok())
                    .as_deref(),
                Some("separator")
            );
            assert!(!separator.properties.contains_key("label"));
            assert_eq!(
                separator
                    .properties
                    .get("visible")
                    .and_then(|value| value.downcast_ref::<bool>().ok()),
                Some(true)
            );
        }
    }

    #[test]
    fn submenu_parent_uses_children_display_and_children_resolve() {
        let menu = projection_full(Some(true), Some(true), Some(true), Instant::now()).menu();
        let root = menu.layout();
        // The root carries no properties (kept): it is the menu
        // itself, not a submenu item, so it takes no children-display.
        assert!(root.properties.is_empty());
        let parent = find_properties(&root, MENU_ID_DEFAULT).expect("parent present");
        assert_eq!(
            string_property(&parent, "children-display").as_deref(),
            Some("submenu")
        );
        assert!(!parent.contains_key("type"), "parent type stays unset");
        for id in [
            MENU_ID_STATUS,
            MENU_ID_TILE_TOGGLE,
            MENU_ID_SETTINGS,
            MENU_ID_DEFAULT_TILED,
            MENU_ID_DEFAULT_FLOATING,
        ] {
            let properties = find_properties(&root, id).expect("row present");
            assert!(
                !properties.contains_key("children-display"),
                "childless row {id} carries no children-display"
            );
        }
        // GetLayout resolves the parent and both nested children.
        let (_, parent_layout) = menu.get_layout(MENU_ID_DEFAULT, -1, Vec::new()).unwrap();
        assert_eq!(parent_layout.id, MENU_ID_DEFAULT);
        assert_eq!(
            child_ids(&parent_layout),
            vec![MENU_ID_DEFAULT_TILED, MENU_ID_DEFAULT_FLOATING]
        );
        for (id, label, state) in [
            (MENU_ID_DEFAULT_TILED, "Tiled", 1),
            (MENU_ID_DEFAULT_FLOATING, "Floating", 0),
        ] {
            let (_, child) = menu.get_layout(id, -1, Vec::new()).unwrap();
            assert_eq!(child.id, id);
            assert!(child.children.is_empty());
            assert_eq!(
                string_property(&child.properties, "label").as_deref(),
                Some(label)
            );
            assert_eq!(
                child
                    .properties
                    .get("toggle-state")
                    .and_then(|value| value.downcast_ref::<i32>().ok()),
                Some(state)
            );
            assert!(!child.properties.contains_key("children-display"));
            assert!(!child.properties.contains_key("type"));
        }
        // Property reads resolve nested ids the same way.
        assert_eq!(
            menu.get_property(MENU_ID_DEFAULT, "children-display".to_owned())
                .unwrap()
                .downcast_ref::<String>()
                .ok(),
            Some("submenu".to_owned())
        );
        assert_eq!(
            menu.get_property(MENU_ID_DEFAULT_TILED, "label".to_owned())
                .unwrap()
                .downcast_ref::<String>()
                .ok(),
            Some("Tiled".to_owned())
        );
        assert!(menu.get_property(99, "label".to_owned()).is_err());
        assert!(
            menu.get_property(MENU_ID_DEFAULT_TILED, "children-display".to_owned())
                .is_err()
        );
        let group = menu.get_group_properties(
            vec![MENU_ID_DEFAULT, MENU_ID_DEFAULT_TILED, 999],
            Vec::new(),
        );
        assert_eq!(
            group.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![MENU_ID_DEFAULT, MENU_ID_DEFAULT_TILED]
        );
        let filtered =
            menu.get_group_properties(vec![MENU_ID_DEFAULT_TILED], vec!["label".to_owned()]);
        assert_eq!(filtered.len(), 1);
        assert!(filtered[0].1.contains_key("label"));
        assert!(!filtered[0].1.contains_key("enabled"));
        let all = menu.get_group_properties(Vec::new(), Vec::new());
        for id in [
            MENU_ID_DEFAULT,
            MENU_ID_DEFAULT_TILED,
            MENU_ID_DEFAULT_FLOATING,
        ] {
            assert!(all.iter().any(|(item, _)| *item == id));
        }
    }

    #[test]
    fn get_layout_recursion_depth_bounds_nested_children() {
        let menu = projection_full(Some(true), Some(true), Some(true), Instant::now()).menu();
        // Depth 0: the requested item only, no children.
        let (_, root) = menu.get_layout(0, 0, Vec::new()).unwrap();
        assert!(root.children.is_empty());
        let (_, parent) = menu.get_layout(MENU_ID_DEFAULT, 0, Vec::new()).unwrap();
        assert!(parent.children.is_empty());
        assert_eq!(
            string_property(&parent.properties, "children-display").as_deref(),
            Some("submenu")
        );
        // Depth 1: direct children only.
        let (_, parent) = menu.get_layout(MENU_ID_DEFAULT, 1, Vec::new()).unwrap();
        assert_eq!(
            child_ids(&parent),
            vec![MENU_ID_DEFAULT_TILED, MENU_ID_DEFAULT_FLOATING]
        );
        let (_, root) = menu.get_layout(0, 1, Vec::new()).unwrap();
        let root_parent =
            find_properties(&root, MENU_ID_DEFAULT).expect("parent present at depth 1");
        assert_eq!(
            string_property(&root_parent, "children-display").as_deref(),
            Some("submenu")
        );
        assert!(
            find_properties(&root, MENU_ID_DEFAULT_TILED).is_none(),
            "depth 1 from the root stops above the submenu children"
        );
        // Unknown default: children absent from the render do not resolve.
        let stale = projection_full(None, None, None, Instant::now()).menu();
        assert!(
            stale
                .get_layout(MENU_ID_DEFAULT_TILED, -1, Vec::new())
                .is_err()
        );
        assert!(menu.get_layout(99, -1, Vec::new()).is_err());
    }

    #[test]
    fn submenu_parent_click_writes_nothing() {
        // The parent is not an event row; a stray click on it falls
        // through dispatch without reaching the default write. Child
        // dispatch reaches `request_default` by id match (10/11 in
        // `dispatch_event`), exercised via `request_default_with`
        // elsewhere so no real writer runs here.
        assert!(!is_menu_event(MENU_ID_DEFAULT, "clicked"));
        let menu = projection_full(Some(true), Some(true), Some(true), Instant::now()).menu();
        assert!(zbus::block_on(menu.dispatch_event(MENU_ID_DEFAULT, "clicked", None)).is_ok());
    }

    #[test]
    fn default_write_failure_returns_err_without_reconfigure() {
        let made = projection_full(Some(true), Some(true), Some(true), Instant::now());
        let mut reconfig_called = false;
        let result = made.request_default_with(
            true,
            |_| {
                reconfig_called = true;
                (Err("write-failed"), Err("reconfigure-skipped"))
            },
            |_| {},
        );
        assert!(result.is_err());
        assert!(reconfig_called);
    }

    #[test]
    fn default_reconfigure_failure_still_ok_after_persist() {
        let made = projection_full(Some(true), Some(true), Some(true), Instant::now());
        let mut lines = Vec::new();
        let result = made.request_default_with(
            true,
            |_| (Ok(()), Err("reconfigure-failed")),
            |line| lines.push(line.to_owned()),
        );
        assert!(result.is_ok());
        assert!(
            lines
                .iter()
                .any(|line| line.contains("outcome=reconfigure-failed"))
        );
    }

    #[test]
    fn toggle_and_default_outcome_lines_are_bounded_without_identity() {
        for line in [
            toggle_outcome_line("intent"),
            toggle_outcome_line("sent-unconfirmed"),
            toggle_outcome_line("stale-refused"),
            toggle_outcome_line("invoke-failed"),
            default_outcome_line("persist", "intent", true),
            default_outcome_line("persist", "written", false),
            default_outcome_line("persist", "stale-refused", true),
            default_outcome_line("persist", "stale-refused", false),
            default_outcome_line("reconfigure", "sent-unconfirmed", true),
            default_outcome_line("reconfigure", "reconfigure-failed", false),
        ] {
            assert!(!line.contains('\n'));
            assert!(!line.contains("ws-1"));
            assert!(!line.contains("/component/"));
        }
        assert_eq!(
            toggle_outcome_line("intent"),
            "omnitiler:route-diag component=tray-endpoint stage=toggle event=invoke outcome=intent"
        );
    }

    fn publish_fresh(
        state: &Arc<Mutex<TrayState>>,
        revision: i32,
        scope: &str,
        tiled: bool,
        default_tiled: bool,
    ) {
        state
            .lock()
            .unwrap()
            .publish_snapshot(
                crate::tray_endpoint::TRAY_SCHEMA,
                "generation".to_owned(),
                revision,
                true,
                "out-a".to_owned(),
                scope.to_owned(),
                tiled,
                default_tiled,
                "null".to_owned(),
                0,
            )
            .unwrap();
    }

    #[test]
    fn menu_fingerprint_tracks_scope_tiled_default_and_stale() {
        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        let made = TrayProjection::new(Arc::clone(&state), Instant::now());
        assert_eq!(made.menu_fingerprint(), None);
        publish_fresh(&state, 0, "ws-1", true, true);
        assert_eq!(
            made.menu_fingerprint(),
            Some(("ws-1".to_owned(), "out-a".to_owned(), true, true, None))
        );
        // Same Active status, different tiled: fingerprint must differ so the
        // menu emits even though SNI stays Active.
        publish_fresh(&state, 1, "ws-1", false, true);
        assert_eq!(made.status(), "Active");
        assert_eq!(
            made.menu_fingerprint(),
            Some(("ws-1".to_owned(), "out-a".to_owned(), false, true, None))
        );
        publish_fresh(&state, 2, "ws-2", false, true);
        assert_eq!(
            made.menu_fingerprint(),
            Some(("ws-2".to_owned(), "out-a".to_owned(), false, true, None))
        );
        publish_fresh(&state, 3, "ws-2", false, false);
        assert_eq!(
            made.menu_fingerprint(),
            Some(("ws-2".to_owned(), "out-a".to_owned(), false, false, None))
        );
    }

    #[test]
    fn emit_guarded_emits_menu_update_when_only_menu_changes() {
        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        publish_fresh(&state, 0, "ws-1", true, true);
        let made = TrayProjection::new(Arc::clone(&state), Instant::now());
        let mut sends = 0;
        zbus::block_on(
            made.emit_guarded(Duration::from_secs(2), |status, menu, _, _, _, _| {
                sends += 1;
                assert_eq!(status, "Active");
                assert_eq!(
                    menu,
                    Some(("ws-1".to_owned(), "out-a".to_owned(), true, true, None))
                );
                async { Ok(()) }
            }),
        )
        .unwrap();
        assert_eq!(sends, 1);
        // Steady state: same status and same menu stays silent.
        zbus::block_on(
            made.emit_guarded(Duration::from_secs(2), |_, _, _, _, _, _| async {
                panic!("steady state must not send");
                #[allow(unreachable_code)]
                Ok(())
            }),
        )
        .unwrap();
        // Accepted fresh snapshot flips only tiled: status stays Active but
        // the menu must emit again.
        publish_fresh(&state, 1, "ws-1", false, true);
        assert_eq!(made.status(), "Active");
        let mut menu_sends = 0;
        zbus::block_on(
            made.emit_guarded(Duration::from_secs(2), |status, menu, _, _, _, _| {
                menu_sends += 1;
                assert_eq!(status, "Active");
                assert_eq!(
                    menu,
                    Some(("ws-1".to_owned(), "out-a".to_owned(), false, true, None))
                );
                async { Ok(()) }
            }),
        )
        .unwrap();
        assert_eq!(menu_sends, 1, "tiled-only change must emit menu update");
        // Duplicate after remembering stays silent again.
        zbus::block_on(
            made.emit_guarded(Duration::from_secs(2), |_, _, _, _, _, _| async {
                panic!("duplicate menu must stay silent");
                #[allow(unreachable_code)]
                Ok(())
            }),
        )
        .unwrap();
        // Scope-only change also emits.
        publish_fresh(&state, 2, "ws-2", false, true);
        let mut scope_sends = 0;
        zbus::block_on(
            made.emit_guarded(Duration::from_secs(2), |_, menu, _, _, _, _| {
                scope_sends += 1;
                assert_eq!(
                    menu,
                    Some(("ws-2".to_owned(), "out-a".to_owned(), false, true, None))
                );
                async { Ok(()) }
            }),
        )
        .unwrap();
        assert_eq!(scope_sends, 1);
    }

    #[test]
    fn reconfigure_message_sets_noreply_expected_without_waiting() {
        // Behavior, not call shape: the built message carries the D-Bus
        // NoReplyExpected flag, targets the KWin reconfigure route, and has
        // an empty body, so `Connection::send` fire-and-forget never waits
        // for the reply Q_NOREPLY never sends (KWin src/dbusinterface.h).
        let message = reconfigure_noreply_message().expect("reconfigure message builds");
        assert!(
            message
                .primary_header()
                .flags()
                .contains(zbus::message::Flags::NoReplyExpected)
        );
        let header = message.header();
        assert_eq!(
            header.path().map(|path| path.to_string()).as_deref(),
            Some(KWIN_RECONFIGURE_PATH)
        );
        assert_eq!(
            header.interface().map(|iface| iface.to_string()).as_deref(),
            Some(KWIN_RECONFIGURE_IFACE)
        );
        assert_eq!(
            header.member().map(|member| member.to_string()).as_deref(),
            Some(KWIN_RECONFIGURE_METHOD)
        );
        let body: () = message.body().deserialize().expect("empty body");
        assert_eq!(body, ());
    }

    #[test]
    fn menu_projected_line_is_bounded_without_scope_identity() {
        let line = crate::tray_endpoint::menu_projected_line(false, true);
        assert!(line.contains("outcome=menu-updated"));
        assert!(line.contains("tiled=false"));
        assert!(line.contains("defaultTiled=true"));
        assert!(!line.contains("ws-1"));
        assert!(!line.contains('\n'));
    }

    #[test]
    fn empty_scope_disables_toggle_but_keeps_default_radios() {
        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        publish_fresh(&state, 0, "", true, true);
        let made = TrayProjection::new(Arc::clone(&state), Instant::now());
        assert!(!TrayProjection::scope_is_fresh(&made.view()));
        assert_eq!(made.current_toggle_request(), None);
        let rows = layout_rows(&made.menu());
        assert!(!row_by_id(&rows, MENU_ID_TILE_TOGGLE).2);
        assert_eq!(row_by_id(&rows, MENU_ID_TILE_TOGGLE).3, Some(0));
        assert!(row_by_id(&rows, MENU_ID_DEFAULT).2);
        let children = child_rows(&made.menu(), MENU_ID_DEFAULT);
        assert_eq!(row_by_id(&children, MENU_ID_DEFAULT_TILED).3, Some(1));
        assert_eq!(row_by_id(&children, MENU_ID_DEFAULT_FLOATING).3, Some(0));
    }

    #[test]
    fn empty_scope_toggle_refuses_without_invoking_while_default_persists() {
        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        publish_fresh(&state, 0, "", true, false);
        let made = TrayProjection::new(Arc::clone(&state), Instant::now());
        // Empty scope never resolves a toggle request, so dispatch
        // refuses stale before any send can happen.
        assert_eq!(made.current_toggle_request(), None);
        let menu = made.menu();
        let error =
            zbus::block_on(menu.dispatch_event(MENU_ID_TILE_TOGGLE, "clicked", None)).unwrap_err();
        assert!(format!("{error:?}").contains("stale"));
        // Default radios stay usable on empty scope: persist path still runs.
        let result = made.request_default_with(
            true,
            |value| {
                assert!(value);
                (Ok(()), Ok(()))
            },
            |_| {},
        );
        assert!(result.is_ok());
    }

    #[test]
    fn emit_guarded_flags_distinguish_menu_only_from_status_change() {
        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        publish_fresh(&state, 0, "ws-1", true, true);
        let made = TrayProjection::new(Arc::clone(&state), Instant::now());
        // First emission is both status and menu (fresh cache).
        let mut first = None;
        zbus::block_on(
            made.emit_guarded(Duration::from_secs(2), |status, menu, _, sc, mc, _| {
                first = Some((status, menu, sc, mc));
                async { Ok(()) }
            }),
        )
        .unwrap();
        let (_, _, status_changed, menu_changed) = first.expect("first emits");
        assert!(status_changed);
        assert!(menu_changed);
        // Tiled-only flip: status unchanged, menu changed.
        publish_fresh(&state, 1, "ws-1", false, true);
        let mut second = None;
        zbus::block_on(
            made.emit_guarded(Duration::from_secs(2), |status, menu, _, sc, mc, _| {
                second = Some((status, menu, sc, mc));
                async { Ok(()) }
            }),
        )
        .unwrap();
        let (status, menu, status_changed, menu_changed) = second.expect("menu-only emits");
        assert_eq!(status, "Active");
        assert_eq!(
            menu,
            Some(("ws-1".to_owned(), "out-a".to_owned(), false, true, None))
        );
        assert!(!status_changed, "Active unchanged must not re-emit status");
        assert!(menu_changed);
    }

    #[test]
    fn kwriteconfig_resolves_baked_absolute_or_path_fallback() {
        // Fixed call shape for an explicit executable (Nix absolute or dev).
        let nix_argv = kwriteconfig_argv_for("/run/current-system/sw/bin/kwriteconfig6", true);
        assert_eq!(nix_argv[0], "/run/current-system/sw/bin/kwriteconfig6");
        assert_eq!(nix_argv[1..4], ["--file", "kwinrc", "--group"]);
        // Runtime resolver: baked absolute in Nix, PATH fallback in dev.
        let resolved = kwriteconfig_executable();
        let is_baked_absolute = std::path::Path::new(resolved).is_absolute();
        assert!(
            is_baked_absolute || resolved == KWRITECONFIG_EXECUTABLE,
            "resolver must be absolute baked or PATH fallback"
        );
        assert_eq!(
            kwriteconfig_argv(true)[0],
            resolved,
            "argv must use the resolved writer"
        );
        assert_eq!(KWRITECONFIG_EXECUTABLE, "kwriteconfig6");
    }

    fn layout_ids(menu: &DbusMenu) -> Vec<i32> {
        menu.layout()
            .children
            .iter()
            .map(|child| {
                child
                    .downcast_ref::<(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>()
                    .expect("layout child decodes")
                    .0
            })
            .collect()
    }

    /// Decoded layout row: (id, label, enabled, toggle-state,
    /// toggle-type, visible).
    type LayoutRow = (i32, String, bool, Option<i32>, Option<String>, Option<bool>);

    fn child_ids(layout: &MenuLayout) -> Vec<i32> {
        layout
            .children
            .iter()
            .map(|child| {
                child
                    .downcast_ref::<(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>()
                    .expect("layout child decodes")
                    .0
            })
            .collect()
    }

    fn layout_rows(menu: &DbusMenu) -> Vec<LayoutRow> {
        menu.layout()
            .children
            .iter()
            .filter_map(|child| {
                let (id, properties, _children) = child
                    .downcast_ref::<(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>()
                    .expect("layout child decodes");
                if properties.contains_key("label") {
                    Some((
                        id,
                        properties["label"]
                            .downcast_ref::<String>()
                            .expect("label present"),
                        properties["enabled"]
                            .downcast_ref::<bool>()
                            .expect("enabled present"),
                        properties
                            .get("toggle-state")
                            .and_then(|value| value.downcast_ref::<i32>().ok()),
                        properties
                            .get("toggle-type")
                            .and_then(|value| value.downcast_ref::<String>().ok()),
                        properties
                            .get("visible")
                            .and_then(|value| value.downcast_ref::<bool>().ok()),
                    ))
                } else {
                    None
                }
            })
            .collect()
    }

    fn row_by_id(rows: &[LayoutRow], id: i32) -> LayoutRow {
        rows.iter()
            .find(|row| row.0 == id)
            .expect("row present")
            .clone()
    }

    /// Properties of the layout item with `id`, searching nested
    /// submenu children as well as top-level rows (`None` if absent).
    fn find_properties(layout: &MenuLayout, id: i32) -> Option<HashMap<String, OwnedValue>> {
        for child in &layout.children {
            let (child_id, properties, children) = child
                .downcast_ref::<(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>()
                .expect("layout child decodes");
            if child_id == id {
                return Some(properties);
            }
            let nested = MenuLayout {
                id: child_id,
                properties,
                children,
            };
            if let Some(found) = find_properties(&nested, id) {
                return Some(found);
            }
        }
        None
    }

    fn string_property(properties: &HashMap<String, OwnedValue>, name: &str) -> Option<String> {
        properties
            .get(name)
            .and_then(|value| value.downcast_ref::<String>().ok())
    }

    /// Child rows of one top-level layout item, decoded the same way
    /// as `layout_rows` (empty when the item has no submenu).
    fn child_rows(menu: &DbusMenu, parent_id: i32) -> Vec<LayoutRow> {
        let layout = menu.layout();
        let parent = layout
            .children
            .iter()
            .find_map(|child| {
                let (id, _properties, children) = child
                    .downcast_ref::<(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>()
                    .expect("layout child decodes");
                (id == parent_id).then_some(children)
            })
            .expect("parent row present");
        parent
            .iter()
            .filter_map(|child| {
                let (id, properties, _children) = child
                    .downcast_ref::<(i32, HashMap<String, OwnedValue>, Vec<OwnedValue>)>()
                    .expect("layout child decodes");
                if properties.contains_key("label") {
                    Some((
                        id,
                        properties["label"]
                            .downcast_ref::<String>()
                            .expect("label present"),
                        properties["enabled"]
                            .downcast_ref::<bool>()
                            .expect("enabled present"),
                        properties
                            .get("toggle-state")
                            .and_then(|value| value.downcast_ref::<i32>().ok()),
                        properties
                            .get("toggle-type")
                            .and_then(|value| value.downcast_ref::<String>().ok()),
                        properties
                            .get("visible")
                            .and_then(|value| value.downcast_ref::<bool>().ok()),
                    ))
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn conflict_overlay_menu_and_status() {
        let made = projection(Some(true), Instant::now());
        assert_eq!(made.status_notifier_item().overlay_icon_name(), "");
        // Absent conflict: no conflict row in the rendered layout.
        assert!(!layout_ids(&made.menu()).contains(&MENU_ID_CONFLICT));
        made.set_conflict(true);
        assert_eq!(
            made.status_notifier_item().overlay_icon_name(),
            OVERLAY_ICON_WARNING
        );
        let rows = layout_rows(&made.menu());
        assert_eq!(rows.first().map(|row| row.0), Some(MENU_ID_CONFLICT));
        let conflict = row_by_id(&rows, MENU_ID_CONFLICT);
        assert_eq!(conflict.1, CONFLICT_LABEL);
        assert_eq!(
            conflict.2,
            TrayProjection::settings_available_for(SETTINGS_EXECUTABLE)
        );
        assert_eq!(conflict.5, Some(true));
        assert_eq!(made.status(), "Active");
        // A stale snapshot keeps the warning without changing status.
        let stale = projection(None, Instant::now());
        stale.set_conflict(true);
        assert_eq!(stale.status(), "NeedsAttention");
        assert_eq!(
            stale.status_notifier_item().overlay_icon_name(),
            OVERLAY_ICON_WARNING
        );
        assert_eq!(
            layout_rows(&stale.menu()).first().map(|row| row.0),
            Some(MENU_ID_CONFLICT)
        );
        made.set_conflict(false);
        assert_eq!(made.status_notifier_item().overlay_icon_name(), "");
        assert!(!layout_ids(&made.menu()).contains(&MENU_ID_CONFLICT));
    }

    #[test]
    fn conflict_refresh_progression_emits_only_on_change() {
        let made = projection(Some(true), Instant::now());
        // Settle status/menu; clean startup already agrees on no-warning.
        zbus::block_on(
            made.emit_guarded(Duration::from_secs(2), |_, _, _, _, _, _| async { Ok(()) }),
        )
        .unwrap();
        // One watchdog tick: store on Some (None keeps state), then emit.
        let tick = |read: Option<bool>| {
            if let Some(conflict) = read {
                made.set_conflict(conflict);
            }
            let mut sent = false;
            zbus::block_on(
                made.emit_guarded(Duration::from_secs(2), |_, _, _, _, _, _| {
                    sent = true;
                    async { Ok(()) }
                }),
            )
            .unwrap();
            sent
        };

        assert!(tick(Some(true)));
        assert_eq!(
            made.status_notifier_item().overlay_icon_name(),
            OVERLAY_ICON_WARNING
        );
        assert!(!tick(Some(true)), "identical repeat must stay silent");
        assert!(!tick(None), "unknown read must keep state silently");
        assert_eq!(
            made.status_notifier_item().overlay_icon_name(),
            OVERLAY_ICON_WARNING
        );
        assert!(tick(Some(false)));
        assert_eq!(made.status_notifier_item().overlay_icon_name(), "");
        assert!(!tick(Some(false)));
        assert!(tick(Some(true)));
        assert_eq!(made.status(), "Active");
        let line = conflict_projected_line(true);
        assert!(line.contains("outcome=conflict-updated"));
        assert!(line.contains("conflict=true"));
        assert!(!line.contains('\n'));
    }

    #[test]
    fn sni_payload_uses_captured_conflict_not_live_state() {
        // The emission snapshot must win over a mid-send shared-state flip.
        let made = projection(Some(true), Instant::now());
        made.set_conflict(true);
        let captured_clear = made.sni_changed("Active", false);
        assert_eq!(
            captured_clear["OverlayIconName"]
                .downcast_ref::<String>()
                .ok(),
            Some(String::new()),
            "captured false must render no overlay even while shared is set"
        );
        made.set_conflict(false);
        let captured_set = made.sni_changed("Active", true);
        assert_eq!(
            captured_set["OverlayIconName"]
                .downcast_ref::<String>()
                .ok(),
            Some(OVERLAY_ICON_WARNING.to_owned()),
            "captured true must render the warning even after shared clears"
        );
    }

    #[test]
    fn conflict_row_routes_to_settings() {
        assert!(is_menu_event(MENU_ID_CONFLICT, "clicked"));
        assert!(!is_menu_event(MENU_ID_CONFLICT, "pressed"));
        let made = projection(Some(true), Instant::now());
        made.set_conflict(true);
        let menu = made.menu();
        assert!(menu.get_layout(MENU_ID_CONFLICT, -1, Vec::new()).is_ok());
    }

    #[test]
    fn absent_conflict_click_is_ignored() {
        // No conflict: the row is absent from the layout, so a stray
        // direct click must not route to Settings (in dev this would
        // otherwise surface a launcher error; with a baked launcher it
        // would spawn).
        let menu = projection(Some(true), Instant::now()).menu();
        assert!(!layout_ids(&menu).contains(&MENU_ID_CONFLICT));
        assert!(menu.get_layout(MENU_ID_CONFLICT, -1, Vec::new()).is_err());
        assert!(zbus::block_on(menu.dispatch_event(MENU_ID_CONFLICT, "clicked", None)).is_ok());
    }

    fn roster_wire_json(roster: &Roster) -> String {
        serde_json::json!({
            "generation": roster.generation,
            "revision": roster.revision,
            "outputs": roster.outputs.iter().map(|output| serde_json::json!({
                "key": output.key,
                "origin": output.origin,
                "primary": output.primary,
                "workspaces": output.workspaces.iter().map(|workspace| serde_json::json!({
                    "id": workspace.id,
                    "ordinal": workspace.ordinal,
                    "active": workspace.active,
                    "spare": workspace.spare,
                    "selectable": workspace.selectable,
                    "occupancyUnknown": workspace.occupancy_unknown,
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
        .to_string()
    }

    fn publish_roster(state: &Arc<Mutex<TrayState>>, revision: i32, roster: &Roster) {
        state
            .lock()
            .unwrap()
            .publish_snapshot(
                crate::tray_endpoint::TRAY_SCHEMA,
                "generation".to_owned(),
                revision,
                true,
                "out-a".to_owned(),
                "wl-1".to_owned(),
                true,
                true,
                roster_wire_json(roster),
                0,
            )
            .unwrap();
    }

    fn sample_roster(revision: &str) -> Roster {
        Roster {
            generation: "gen-1".to_owned(),
            revision: revision.to_owned(),
            outputs: vec![RosterOutput {
                key: "out-a".to_owned(),
                origin: Some((0, 0)),
                primary: true,
                workspaces: vec![
                    RosterWorkspace {
                        id: "wl-1".to_owned(),
                        ordinal: 1,
                        active: true,
                        spare: false,
                        selectable: true,
                        occupancy_unknown: false,
                    },
                    RosterWorkspace {
                        id: "wl-2".to_owned(),
                        ordinal: 2,
                        active: false,
                        spare: true,
                        selectable: false,
                        occupancy_unknown: false,
                    },
                    RosterWorkspace {
                        id: "wl-3".to_owned(),
                        ordinal: 3,
                        active: false,
                        spare: false,
                        selectable: true,
                        occupancy_unknown: true,
                    },
                ],
            }],
        }
    }

    fn roster_projection(
        revision: i32,
        roster: &Roster,
    ) -> (Arc<Mutex<TrayState>>, TrayProjection) {
        let state = Arc::new(Mutex::new(TrayState::default()));
        state.lock().unwrap().owner_changed(Some(":kwin"));
        publish_roster(&state, revision, roster);
        let projection = TrayProjection::new(Arc::clone(&state), Instant::now());
        (state, projection)
    }

    fn dynamic_rows(menu: &DbusMenu) -> Vec<LayoutRow> {
        layout_rows(menu)
            .into_iter()
            .filter(|row| row.0 >= FIRST_DYNAMIC_MENU_ID)
            .collect()
    }

    #[test]
    fn workspace_rows_render_roster_labels_checkmarks_and_unique_dynamic_ids() {
        let (_state, made) = roster_projection(0, &sample_roster("1"));
        let menu = made.menu();
        assert_eq!(menu.layout().id, 0);
        let ids = child_ids(&menu.layout());
        assert!(
            ids.windows(2).all(|pair| pair[0] != pair[1]),
            "every rendered id is unique at its position: {ids:?}"
        );
        let rows = dynamic_rows(&menu);
        assert_eq!(rows.len(), 3, "single output renders no heading");
        assert_eq!(rows[0].1, "Workspace 1");
        assert!(rows[0].2, "active row is enabled");
        assert_eq!(rows[0].3, Some(1), "active row is checked");
        assert_eq!(rows[0].4.as_deref(), Some("checkmark"));
        assert_eq!(rows[1].1, "Workspace 2 (spare)");
        assert!(!rows[1].2, "unselectable spare renders disabled");
        assert_eq!(rows[1].3, Some(0));
        assert_eq!(rows[2].1, "Workspace 3 (occupancy unknown)");
        assert!(rows[2].2);
        assert_eq!(rows[2].3, Some(0));

        // Null roster: no workspace rows at all.
        let plain = projection_full(Some(true), Some(true), Some(true), Instant::now()).menu();
        assert!(dynamic_rows(&plain).is_empty());
    }

    #[test]
    fn workspace_display_order_headings_and_exact_click_resolution() {
        let roster = Roster {
            generation: "gen-1".to_owned(),
            revision: "5".to_owned(),
            outputs: vec![
                RosterOutput {
                    key: "out-b".to_owned(),
                    origin: Some((1920, 0)),
                    primary: false,
                    workspaces: vec![RosterWorkspace {
                        id: "wl-b1".to_owned(),
                        ordinal: 1,
                        active: false,
                        spare: false,
                        selectable: true,
                        occupancy_unknown: false,
                    }],
                },
                RosterOutput {
                    key: "out-a".to_owned(),
                    origin: Some((0, 0)),
                    primary: false,
                    workspaces: vec![RosterWorkspace {
                        id: "wl-a1".to_owned(),
                        ordinal: 1,
                        active: true,
                        spare: false,
                        selectable: true,
                        occupancy_unknown: false,
                    }],
                },
            ],
        };
        let (_state, made) = roster_projection(0, &roster);
        let menu = made.menu();
        let rows = dynamic_rows(&menu);
        let labels: Vec<&str> = rows.iter().map(|row| row.1.as_str()).collect();
        assert_eq!(
            labels,
            vec!["Display 1", "Workspace 1", "Display 2", "Workspace 1"],
            "known origins sort by x before heading numbering"
        );
        assert!(!rows[0].2 && !rows[2].2, "headings render disabled");
        // The displayed-first workspace resolves exactly (no connection
        // in this unit seam, so resolution success surfaces as the
        // transport refusal, distinct from a stale refusal).
        let workspace_id = rows[1].0;
        let error = zbus::block_on(menu.dispatch_event(workspace_id, "clicked", None)).unwrap_err();
        assert!(
            format!("{error:?}").contains("transport unavailable"),
            "exact pair resolved, got: {error:?}"
        );
        let heading_id = rows[0].0;
        let error = zbus::block_on(menu.dispatch_event(heading_id, "clicked", None)).unwrap_err();
        assert!(
            format!("{error:?}").contains("stale"),
            "heading click refuses as stale, got: {error:?}"
        );
        // Exact pair identity behind the resolution.
        let (view, rendered) = menu.render();
        let request = menu
            .resolve_workspace_click(&view, &rendered, workspace_id)
            .unwrap();
        assert_eq!(
            request,
            WorkspaceSelectRequest {
                generation: "gen-1".to_owned(),
                revision: "5".to_owned(),
                out: "out-a".to_owned(),
                ws: "wl-a1".to_owned(),
            }
        );
    }

    #[test]
    fn workspace_click_refuses_stale_disabled_and_superseded_rows() {
        let (state, made) = roster_projection(0, &sample_roster("1"));
        let menu = made.menu();
        let rows = dynamic_rows(&menu);
        let spare_id = rows[1].0;
        let error = zbus::block_on(menu.dispatch_event(spare_id, "clicked", None)).unwrap_err();
        assert!(
            format!("{error:?}").contains("stale"),
            "disabled spare refuses without sending, got: {error:?}"
        );
        let stale_id = rows[0].0;
        publish_roster(&state, 1, &sample_roster("2"));
        let refreshed = dynamic_rows(&menu);
        let fresh_id = refreshed[0].0;
        assert_ne!(stale_id, fresh_id, "refresh never recycles an id");
        let error = zbus::block_on(menu.dispatch_event(stale_id, "clicked", None)).unwrap_err();
        assert!(
            format!("{error:?}").contains("stale"),
            "superseded row refuses, got: {error:?}"
        );
        assert!(menu.get_layout(stale_id, -1, Vec::new()).is_err());
        assert!(menu.get_layout(fresh_id, -1, Vec::new()).is_ok());
        // Re-rendering the same snapshot keeps ids stable.
        assert_eq!(dynamic_rows(&menu)[0].0, fresh_id);
    }

    #[test]
    fn workspace_select_envelope_is_exact_and_never_flips_state() {
        let (state, made) = roster_projection(0, &sample_roster("7"));
        let request = WorkspaceSelectRequest {
            generation: "gen-1".to_owned(),
            revision: "7".to_owned(),
            out: "out-a".to_owned(),
            ws: "wl-2".to_owned(),
        };
        let parsed: serde_json::Value =
            serde_json::from_str(&made.workspace_select_envelope(&request)).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({
                "v": 4,
                "gen": "gen-1",
                "client": "omnitiler-kde-tray",
                "clientCmd": "1",
                "command": {"op": "select-workspace", "out": "out-a", "ws": "wl-2"},
                "rendererInput": {
                    "rev": "7",
                    "target": {"kind": "workspace", "out": "out-a", "ws": "wl-2"}
                }
            })
        );
        let second: serde_json::Value =
            serde_json::from_str(&made.workspace_select_envelope(&request)).unwrap();
        assert_eq!(second["clientCmd"], "2", "clientCmd is monotonic");

        let sent = Arc::new(Mutex::new(Vec::<String>::new()));
        let record = Arc::clone(&sent);
        let result = zbus::block_on(made.request_workspace_select_with(
            request.clone(),
            move |envelope| {
                let record = Arc::clone(&record);
                async move {
                    record.lock().unwrap().push(envelope);
                    Ok(
                        r#"{"v":4,"gen":"gen-1","outcome":"queued","kind":"command","message":""}"#
                            .to_owned(),
                    )
                }
            },
        ));
        assert!(result.is_ok());
        assert_eq!(sent.lock().unwrap().len(), 1);
        // No optimistic checkmark: published active state is untouched
        // until the next snapshot arrives.
        let view = state.lock().unwrap().view(0);
        let roster = view.snapshot.unwrap().roster.unwrap();
        assert!(roster.outputs[0].workspaces[0].active);
        assert!(!roster.outputs[0].workspaces[1].active);

        let duplicate = zbus::block_on(made.request_workspace_select_with(
            request.clone(),
            |_| async {
                Ok(
                    r#"{"v":4,"gen":"gen-1","outcome":"duplicate","kind":"command","message":""}"#
                        .to_owned(),
                )
            },
        ));
        assert!(duplicate.is_ok(), "exact replay duplicate admits");
        let rejected = zbus::block_on(made.request_workspace_select_with(
            request.clone(),
            |_| async {
                Ok(
                    r#"{"v":4,"gen":"gen-1","outcome":"rejected","kind":"command","message":"no"}"#
                        .to_owned(),
                )
            },
        ));
        assert!(rejected.is_err());
        let foreign = zbus::block_on(made.request_workspace_select_with(request, |_| async {
            Ok(
                r#"{"v":4,"gen":"gen-2","outcome":"queued","kind":"command","message":""}"#
                    .to_owned(),
            )
        }));
        assert!(foreign.is_err(), "foreign-generation reply refuses");
    }

    #[test]
    fn menu_path_is_incarnation_scoped_injective_and_exposed_by_sni() {
        assert_ne!(menu_object_path_for(":1.1"), menu_object_path_for(":1.11"));
        assert_ne!(menu_object_path_for(":1.1"), MENU_OBJECT);
        assert!(menu_object_path_for(":1.1").starts_with("/Menu_"));
        let state = Arc::new(Mutex::new(TrayState::default()));
        let made = TrayProjection::with_menu_path(
            Arc::clone(&state),
            Instant::now(),
            Arc::new(Mutex::new(None)),
            menu_object_path_for(":9.9"),
        );
        assert_eq!(made.menu_path(), menu_object_path_for(":9.9"));
        assert_eq!(
            made.status_notifier_item().menu_path().as_str(),
            menu_object_path_for(":9.9")
        );
    }

    #[test]
    fn roster_only_change_updates_the_menu_fingerprint() {
        let (state, made) = roster_projection(0, &sample_roster("1"));
        let before = made.menu_fingerprint();
        assert!(before.is_some());
        publish_roster(&state, 1, &sample_roster("2"));
        assert_ne!(made.menu_fingerprint(), before);
    }

    #[test]
    fn dynamic_id_exhaustion_degrades_to_static_menu_without_reuse() {
        let (state, made) = roster_projection(0, &sample_roster("1"));
        let menu = made.menu();
        let assigned = dynamic_rows(&menu);
        assert!(!assigned.is_empty());
        let old_id = assigned[0].0;
        made.dyn_rows.lock().unwrap().next = i32::MAX as i64 + 1;
        // Same snapshot: already-assigned ids remain valid.
        assert_eq!(dynamic_rows(&menu)[0].0, old_id);
        // Refresh prunes retained ids; exhausted, every dynamic row
        // is omitted but the static menu still renders.
        publish_roster(&state, 1, &sample_roster("2"));
        assert!(
            dynamic_rows(&menu).is_empty(),
            "no new dynamic ids at exhaustion"
        );
        assert!(child_ids(&menu.layout()).contains(&MENU_ID_STATUS));
        // The retired id cannot select a different target.
        let error = zbus::block_on(menu.dispatch_event(old_id, "clicked", None)).unwrap_err();
        assert!(
            format!("{error:?}").contains("stale"),
            "retired id refuses, got: {error:?}"
        );
        assert!(menu.get_layout(old_id, -1, Vec::new()).is_err());
    }

    #[test]
    fn concurrent_renders_and_publications_keep_ids_consistent() {
        // Publishers advance snapshots while renderers run full
        // renders: every render completes under one allocator
        // critical section, so ids inside one render are unique and
        // no render deadlocks against publication.
        let (state, made) = roster_projection(0, &sample_roster("0"));
        let menu = made.menu();
        let mut handles = Vec::new();
        for _ in 0..4 {
            let menu = menu.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..25 {
                    let (_view, rows) = menu.render();
                    let mut ids: Vec<i32> = rows.iter().map(|row| row.id).collect();
                    ids.sort_unstable();
                    ids.dedup();
                    assert_eq!(ids.len(), rows.len(), "ids unique within one render");
                }
            }));
        }
        let publisher_state = Arc::clone(&state);
        handles.push(std::thread::spawn(move || {
            for revision in 1..=50 {
                publish_roster(
                    &publisher_state,
                    revision,
                    &sample_roster(&revision.to_string()),
                );
            }
        }));
        for handle in handles {
            handle.join().expect("worker finished");
        }
    }

    #[test]
    fn rendered_workspace_rows_match_the_shared_app_menu_fixture() {
        // Producer rosters carry numbered targets only; fixture cases
        // using append/fullscreen slots have no roster equivalent and
        // are skipped. Numbered cases compare labels, enabled, and
        // checked state through the production adapter render.
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../test-fixtures/app-menu.json")).unwrap();
        let mut tested = 0_usize;
        for case in fixture["cases"].as_array().expect("fixture cases") {
            let outputs = &case["input"]["outputs"];
            let mut roster_outputs = Vec::new();
            let mut numbered_only = true;
            for output in outputs.as_array().expect("fixture outputs") {
                let key = output["key"].as_str().expect("output key");
                let mut workspaces = Vec::new();
                for workspace in output["workspaces"].as_array().expect("workspaces") {
                    let Some(ordinal) = workspace["target"].as_u64() else {
                        numbered_only = false;
                        break;
                    };
                    workspaces.push(RosterWorkspace {
                        id: format!("{key}-w{ordinal}"),
                        ordinal: u32::try_from(ordinal).expect("ordinal fits"),
                        active: workspace["active"].as_bool().unwrap_or(false),
                        spare: workspace["spare"].as_bool().unwrap_or(false),
                        selectable: workspace["selectable"].as_bool().unwrap_or(false),
                        occupancy_unknown: workspace["occupancyUnknown"].as_bool().unwrap_or(false),
                    });
                }
                if !numbered_only {
                    break;
                }
                let origin = output["origin"].as_array().map(|pair| {
                    (
                        pair[0].as_i64().expect("origin x") as i32,
                        pair[1].as_i64().expect("origin y") as i32,
                    )
                });
                roster_outputs.push(RosterOutput {
                    key: key.to_owned(),
                    origin,
                    primary: output["primary"].as_bool().unwrap_or(false),
                    workspaces,
                });
            }
            if !numbered_only {
                continue;
            }
            tested += 1;
            let roster = Roster {
                generation: "gen-1".to_owned(),
                revision: "1".to_owned(),
                outputs: roster_outputs,
            };
            let (_state, made) = roster_projection(0, &roster);
            let actual: Vec<(String, bool, bool)> = dynamic_rows(&made.menu())
                .iter()
                .map(|row| (row.1.clone(), row.2, row.3 == Some(1)))
                .collect();
            let expected: Vec<(String, bool, bool)> = case["expected"]
                .as_array()
                .expect("expected rows")
                .iter()
                .filter(|row| matches!(row["kind"].as_str(), Some("workspace" | "output")))
                .map(|row| {
                    (
                        row["label"].as_str().expect("label").to_owned(),
                        row["enabled"].as_bool().expect("enabled"),
                        row["checked"].as_bool().expect("checked"),
                    )
                })
                .collect();
            assert_eq!(actual, expected, "fixture case {}", case["name"]);
        }
        assert!(tested > 0, "at least one numbered fixture case exercised");
    }
}
