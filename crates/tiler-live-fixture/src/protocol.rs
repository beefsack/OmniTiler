//! Versioned JSON-lines wire protocol for the live fixture.
//!
//! One JSON object per line. Every request carries the protocol version, a
//! caller-chosen request id, and the per-run connection nonce. Every reply
//! echoes the request id so clients can correlate batches and subscriptions.

use serde::{Deserialize, Serialize};

/// Protocol version. Requests with any other version are rejected.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum bytes per JSON-lines frame (including the newline).
///
/// The bound exists so a buggy or hostile local peer cannot make the fixture
/// buffer an unbounded line and exhaust dev-machine memory; oversize frames
/// are rejected and the connection is closed.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Maximum caller window id length in bytes.
pub const MAX_ID_LEN: usize = 64;

/// Maximum request id length in bytes.
pub const MAX_REQUEST_ID_LEN: usize = 128;

/// Shortest accepted `pause_ui` duration in milliseconds. The short band
/// stays the default: an overlap window that is long enough to observe a
/// daemon reaction, never a stall someone can mistake for a hang.
pub const PAUSE_UI_MIN_MS: u64 = 200;

/// Longest accepted `pause_ui` duration in milliseconds. The cap is hard:
/// 10000 ms forces a 2 s hide timeout with margin for both a graceful
/// stop and a hard-kill adoption inside the same pause, while still
/// bounding damage if a caller misfires.
pub const PAUSE_UI_MAX_MS: u64 = 10_000;

/// Accepted `pause_ui` durations: the short band `200..=500` ms and the
/// long band `3000..=10000` ms. The gap between the bands is rejected so a
/// caller can never accidentally land in an unplanned middle duration.
pub fn pause_ui_duration_allowed(duration_ms: u64) -> bool {
    (PAUSE_UI_MIN_MS..=500).contains(&duration_ms)
        || (3000..=PAUSE_UI_MAX_MS).contains(&duration_ms)
}

/// X11 `WM_CLASS` and Wayland `app_id` shared by every fixture window.
/// Linux-only: native window identity is only set on the Linux backend.
#[cfg(target_os = "linux")]
pub const APP_ID: &str = "OmniTilerTestWindow";

/// Title prefix. The `sentinel/id/run-tag` prefix is server-controlled and
/// never client-settable; a caller `title` suffix is appended after a space.
/// The independently settable body text is `description`, rendered inside
/// the window.
pub const TITLE_SENTINEL: &str = "OmniTilerTestWindow";

/// Window presentation requested by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    Windowed,
    Maximized,
    Minimized,
    BorderlessFullscreen,
    ExclusiveFullscreen,
}

/// Creation-only X11 window type (the KDE/X11 platform example).
///
/// This is a creation-time `_NET_WM_WINDOW_TYPE` hint only. Changing it at
/// runtime is reported as unsupported; the window is never recreated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum X11WindowType {
    Normal,
    Dialog,
    Utility,
    Splash,
}

/// Window stacking level hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowLevel {
    AlwaysOnBottom,
    Normal,
    AlwaysOnTop,
}

/// One-shot attention request. `Clear` clears the client urgency hint only:
/// on X11/KWin the compositor `_NET_WM_STATE_DEMANDS_ATTENTION` persists on
/// an inactive window until that window is activated. Accepted never proves
/// the compositor withdrew the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Attention {
    Informational,
    Critical,
    Clear,
}

/// One decorated-window button the caller wants enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowButton {
    Close,
    Minimize,
    Maximize,
}

/// Preferred theme. `System` resets to the host default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    System,
    Light,
    Dark,
}

/// Full settable window configuration. Every field is optional; absent means
/// "leave at the current value" for `set` and "fixture default" for `spawn`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fields {
    /// Client-area size in physical pixels.
    pub size_px: Option<[u32; 2]>,
    /// Minimum client-area size in physical pixels.
    pub min_size_px: Option<[u32; 2]>,
    /// Maximum client-area size in physical pixels.
    pub max_size_px: Option<[u32; 2]>,
    /// Whether the user may resize the window.
    pub resizable: Option<bool>,
    /// Whether host decorations are shown. Runtime-toggleable where supported.
    pub decorations: Option<bool>,
    /// Presentation mode.
    pub mode: Option<WindowMode>,
    /// Outer/global position in physical pixels where the host supports it.
    pub position_outer_px: Option<[i32; 2]>,
    /// Whether the window is visible.
    pub visible: Option<bool>,
    /// Free text rendered inside the window. Never placed in the title.
    pub description: Option<String>,
    /// Creation-only X11 window type.
    pub x11_window_type: Option<X11WindowType>,
    /// Optional suffix appended to the server-controlled title
    /// (`sentinel/id/run-tag`), separated by a space. The host title getter
    /// is unsupported on Linux, so the suffix lives in `configured` only,
    /// never in `observed`; `snapshot.title` is the constructed full string.
    pub title: Option<String>,
    /// Stacking level hint. No-op on Wayland: reported, never faked.
    pub window_level: Option<WindowLevel>,
    /// One-shot focus request: `true` raises/focuses the window now.
    /// Never stored in `requested`/`configured`; later unrelated patches
    /// never replay it.
    pub focus: Option<bool>,
    /// One-shot attention request. Never stored; never replayed.
    pub attention: Option<Attention>,
    /// Whether the cursor is visible over the window.
    pub cursor_visible: Option<bool>,
    /// Whether the window hit-tests the cursor. The host call returns a
    /// `Result`; failures are reported honestly, never swallowed.
    pub cursor_hittest: Option<bool>,
    /// Decorated-window buttons to enable. No-op on X11/Wayland: reported,
    /// never faked.
    pub enabled_buttons: Option<Vec<WindowButton>>,
    /// Resize increment hint in physical pixels. Not honored on Wayland.
    pub resize_increments_px: Option<[u32; 2]>,
    /// Preferred theme (`system` resets to the host default).
    pub theme: Option<Theme>,
    /// Transparency hint. Creation-time on X11 (32-bit visual), runtime
    /// elsewhere. The software renderer stays opaque; this only forwards
    /// the host hint, it never demonstrates alpha rendering.
    pub transparent: Option<bool>,
    /// Blur-behind hint. Only where the host supports it (Wayland via the
    /// compositor blur protocol); no-op on X11.
    pub blur: Option<bool>,
    /// Creation-only X11 override-redirect flag. Runtime changes are
    /// reported as unsupported; the window is never recreated.
    pub override_redirect: Option<bool>,
    /// Creation-only id of an existing window (spawned earlier in the same
    /// request, or already live) that this window is parented to. Runtime
    /// changes are reported as unsupported. The accepted relationship is
    /// reported in `configured` only, never echoed in `observed`.
    pub parent: Option<String>,
    /// Creation-only modal flag for a parented window. Absent means
    /// non-modal (`false`) when a parent is accepted; an explicit value
    /// requires `parent`. Runtime changes via `set` are reported as
    /// unsupported; toggling at runtime is `set_modal`'s job.
    pub modal: Option<bool>,
}

/// A window creation entry inside a `spawn` request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpawnSpec {
    pub id: String,
    #[serde(flatten)]
    pub fields: Fields,
}

/// Client operation.
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Spawn { windows: Vec<SpawnSpec> },
    Set { ids: Vec<String>, patch: Fields },
    Get { ids: Vec<String> },
    Close { ids: Vec<String> },
    SetModal { ids: Vec<String>, modal: bool },
    List,
    Batch { items: Vec<BatchItem> },
    Subscribe { events: Option<Vec<String>> },
    Unsubscribe,
    PauseUi { duration_ms: u64 },
    Shutdown,
}

/// One ordered step inside a `batch` request. Nested batches, subscriptions
/// and shutdown are rejected per item: a batch stays a plain window-command
/// sequence, never an atomic host transaction.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchItem {
    pub op: String,
    #[serde(default)]
    pub windows: Vec<SpawnSpec>,
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(default)]
    pub patch: Fields,
    #[serde(default)]
    pub modal: Option<bool>,
}

/// A parsed, validated request.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub request_id: String,
    pub nonce: String,
    pub op: Op,
}

/// Envelope parsed before the op body so malformed requests can still be
/// answered with their caller request id when one is recoverable.
#[derive(Debug, Deserialize)]
struct Envelope {
    #[serde(default)]
    v: Option<u32>,
    #[serde(default)]
    request_id: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    op: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParseFailure {
    pub request_id: String,
    pub message: String,
}

impl ParseFailure {
    fn named(request_id: String, message: impl Into<String>) -> Self {
        Self {
            request_id,
            message: message.into(),
        }
    }

    fn anonymous(message: impl Into<String>) -> Self {
        Self {
            request_id: String::new(),
            message: message.into(),
        }
    }
}

/// Caller window ids: short printable tokens, never paths or handles.
pub fn validate_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_ID_LEN {
        return Err(format!("id must be 1..={MAX_ID_LEN} bytes"));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.')
    {
        return Err("id must match [A-Za-z0-9_.-]+".to_string());
    }
    Ok(())
}

fn validate_size_pair(name: &str, size: [u32; 2]) -> Result<(), String> {
    if size[0] == 0 || size[1] == 0 {
        return Err(format!("{name} dimensions must be positive"));
    }
    // No upper geometry bound: the 1 MiB frame already bounds request
    // memory, and callers may target any size (huge sizes simply fail at
    // the host, which reports the failure honestly).
    Ok(())
}

fn validate_description(description: &str) -> Result<(), String> {
    if description.len() > 65536 {
        return Err("description must fit within 65536 bytes".to_string());
    }
    Ok(())
}

/// A title suffix must stay one line: the snapshot header renders it on a
/// single greppable line. Length needs no extra cap: the 1 MiB frame bound
/// already limits request text.
fn validate_title(title: &str) -> Result<(), String> {
    if title.bytes().any(|b| b == b'\n' || b == b'\r') {
        return Err("title must not contain newlines".to_string());
    }
    Ok(())
}

/// Semantic validation shared by spawn specs and set patches.
pub fn validate_fields(fields: &Fields) -> Result<(), String> {
    if let Some(size) = fields.size_px {
        validate_size_pair("size_px", size)?;
    }
    if let Some(min) = fields.min_size_px {
        validate_size_pair("min_size_px", min)?;
    }
    if let Some(max) = fields.max_size_px {
        validate_size_pair("max_size_px", max)?;
    }
    if let (Some(min), Some(max)) = (fields.min_size_px, fields.max_size_px)
        && (min[0] > max[0] || min[1] > max[1])
    {
        return Err("min_size_px must not exceed max_size_px per axis".to_string());
    }
    if let Some(description) = &fields.description {
        validate_description(description)?;
    }
    if let Some(title) = &fields.title {
        validate_title(title)?;
    }
    if let Some(increments) = fields.resize_increments_px {
        validate_size_pair("resize_increments_px", increments)?;
    }
    if let Some(parent) = &fields.parent {
        validate_id(parent).map_err(|e| format!("parent: {e}"))?;
    }
    Ok(())
}

/// Validate a `set` patch against the window's current values: a `min` above
/// the effective (patched or existing) `max` is rejected before reaching the
/// host. Only size hints are merged; other fields need no cross-check.
pub fn validate_merged_hints(existing: &Fields, patch: &Fields) -> Result<(), String> {
    let min = patch.min_size_px.or(existing.min_size_px);
    let max = patch.max_size_px.or(existing.max_size_px);
    if let (Some(min), Some(max)) = (min, max)
        && (min[0] > max[0] || min[1] > max[1])
    {
        return Err("min_size_px must not exceed max_size_px per axis".to_string());
    }
    Ok(())
}

/// Validate one batch item into an executable op. Batch-local only.
pub fn parse_batch_item(item: &BatchItem) -> Result<Op, String> {
    batch_item_op(item)
}

fn batch_item_op(item: &BatchItem) -> Result<Op, String> {
    match item.op.as_str() {
        "spawn" => {
            if item.windows.is_empty() {
                return Err("batch spawn item needs a non-empty windows list".to_string());
            }
            Ok(Op::Spawn {
                windows: item.windows.clone(),
            })
        }
        "set" => {
            if item.ids.is_empty() {
                return Err("batch set item needs a non-empty ids list".to_string());
            }
            Ok(Op::Set {
                ids: item.ids.clone(),
                patch: item.patch.clone(),
            })
        }
        "get" => {
            if item.ids.is_empty() {
                return Err("batch get item needs a non-empty ids list".to_string());
            }
            Ok(Op::Get {
                ids: item.ids.clone(),
            })
        }
        "close" => {
            if item.ids.is_empty() {
                return Err("batch close item needs a non-empty ids list".to_string());
            }
            Ok(Op::Close {
                ids: item.ids.clone(),
            })
        }
        "set_modal" => {
            if item.ids.is_empty() {
                return Err("batch set_modal item needs a non-empty ids list".to_string());
            }
            let Some(modal) = item.modal else {
                return Err("batch set_modal item needs modal".to_string());
            };
            Ok(Op::SetModal {
                ids: item.ids.clone(),
                modal,
            })
        }
        "list" => Ok(Op::List),
        other => Err(format!("op '{other}' is not permitted inside batch")),
    }
}

/// Parse one JSON-lines frame into a validated request.
pub fn parse_request(line: &str) -> Result<Request, ParseFailure> {
    let value: serde_json::Value = serde_json::from_str(line)
        .map_err(|e| ParseFailure::anonymous(format!("invalid JSON: {e}")))?;
    let envelope: Envelope = serde_json::from_value(value.clone())
        .map_err(|e| ParseFailure::anonymous(format!("invalid envelope: {e}")))?;
    let request_id = envelope.request_id.unwrap_or_default();
    let fail = |message: String| ParseFailure::named(request_id.clone(), message);
    if envelope.v != Some(PROTOCOL_VERSION) {
        return Err(fail(format!(
            "unsupported version: expected v{}",
            PROTOCOL_VERSION
        )));
    }
    if request_id.is_empty() || request_id.len() > MAX_REQUEST_ID_LEN {
        return Err(ParseFailure::named(
            request_id,
            "request_id must be 1..=128 bytes",
        ));
    }
    let nonce = envelope.nonce.unwrap_or_default();
    if nonce.is_empty() {
        return Err(fail("missing nonce".to_string()));
    }
    let op_name = envelope.op.unwrap_or_default();
    let op = match op_name.as_str() {
        "spawn" => {
            let body: SpawnBody = serde_json::from_value(value)
                .map_err(|e| fail(format!("invalid spawn body: {e}")))?;
            if body.windows.is_empty() {
                return Err(fail("spawn needs a non-empty windows list".to_string()));
            }
            Op::Spawn {
                windows: body.windows,
            }
        }
        "set" => {
            let body: IdPatchBody = serde_json::from_value(value)
                .map_err(|e| fail(format!("invalid set body: {e}")))?;
            if body.ids.is_empty() {
                return Err(fail("set needs a non-empty ids list".to_string()));
            }
            Op::Set {
                ids: body.ids,
                patch: body.patch,
            }
        }
        "get" => {
            let body: IdsBody = serde_json::from_value(value)
                .map_err(|e| fail(format!("invalid get body: {e}")))?;
            if body.ids.is_empty() {
                return Err(fail("get needs a non-empty ids list".to_string()));
            }
            Op::Get { ids: body.ids }
        }
        "close" => {
            let body: IdsBody = serde_json::from_value(value)
                .map_err(|e| fail(format!("invalid close body: {e}")))?;
            if body.ids.is_empty() {
                return Err(fail("close needs a non-empty ids list".to_string()));
            }
            Op::Close { ids: body.ids }
        }
        "set_modal" => {
            let body: SetModalBody = serde_json::from_value(value)
                .map_err(|e| fail(format!("invalid set_modal body: {e}")))?;
            if body.ids.is_empty() {
                return Err(fail("set_modal needs a non-empty ids list".to_string()));
            }
            let Some(modal) = body.modal else {
                return Err(fail("set_modal needs modal".to_string()));
            };
            Op::SetModal {
                ids: body.ids,
                modal,
            }
        }
        "list" => Op::List,
        "batch" => {
            let body: BatchBody = serde_json::from_value(value)
                .map_err(|e| fail(format!("invalid batch body: {e}")))?;
            if body.items.is_empty() {
                return Err(fail("batch needs a non-empty items list".to_string()));
            }
            // No item-count cap: the 1 MiB frame already bounds batch memory.
            Op::Batch { items: body.items }
        }
        "subscribe" => {
            let body: SubscribeBody = serde_json::from_value(value)
                .map_err(|e| fail(format!("invalid subscribe body: {e}")))?;
            Op::Subscribe {
                events: body.events,
            }
        }
        "unsubscribe" => Op::Unsubscribe,
        "pause_ui" => {
            let body: PauseUiBody = serde_json::from_value(value)
                .map_err(|e| fail(format!("invalid pause_ui body: {e}")))?;
            let Some(duration_ms) = body.duration_ms else {
                return Err(fail("pause_ui needs duration_ms".to_string()));
            };
            // Bounded so a pause is always a short, deterministic
            // overlap window, never an indefinite stall. Two bands: the
            // short-lived 200..=500 overlap probe and the long
            // 3000..=10000 band that forces a 2 s hide timeout (with
            // room for a graceful stop and a hard-kill adoption); the gap
            // in between is rejected so no unplanned middle duration lands.
            if !pause_ui_duration_allowed(duration_ms) {
                return Err(fail(
                    "duration_ms must be 200..=500 or 3000..=10000".to_string(),
                ));
            }
            Op::PauseUi { duration_ms }
        }
        "shutdown" => Op::Shutdown,
        "" => return Err(fail("missing op".to_string())),
        other => return Err(fail(format!("unknown op '{other}'"))),
    };
    Ok(Request {
        request_id,
        nonce,
        op,
    })
}

#[derive(Debug, Deserialize)]
struct SpawnBody {
    #[serde(default)]
    windows: Vec<SpawnSpec>,
}

#[derive(Debug, Deserialize)]
struct IdPatchBody {
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    patch: Fields,
}

#[derive(Debug, Deserialize)]
struct IdsBody {
    #[serde(default)]
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SetModalBody {
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    modal: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct BatchBody {
    #[serde(default)]
    items: Vec<BatchItem>,
}

#[derive(Debug, Deserialize)]
struct SubscribeBody {
    #[serde(default)]
    events: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct PauseUiBody {
    #[serde(default)]
    duration_ms: Option<u64>,
}

/// Per-field application outcome: an accepted setter is only proof the
/// request reached the host, never proof the host settled on the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldStatus {
    Accepted,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FieldOutcome {
    pub field: String,
    pub status: FieldStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl FieldOutcome {
    pub fn accepted(field: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            status: FieldStatus::Accepted,
            detail: None,
        }
    }

    pub fn unsupported(field: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            status: FieldStatus::Unsupported,
            detail: Some(detail.into()),
        }
    }
}

/// Host-observed window state. `None` serializes to null and means unknown:
/// the host offers no trustworthy reading for that field.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Observed {
    pub size_px: Option<[u32; 2]>,
    pub position_outer_px: Option<[i32; 2]>,
    pub mode: Option<WindowMode>,
    pub visible: Option<bool>,
    pub scale_factor: Option<f64>,
    pub logical_size_px: Option<[u32; 2]>,
    /// Real focus readback (`has_focus`). `None` means unknown.
    pub focused: Option<bool>,
    /// `WM_GETMINMAXINFO` delivery counters for this exact HWND, Windows
    /// only (see [`GetMinmaxInfoCounts`]). `None` on every other backend
    /// and when the receipt witness could not be installed.
    pub getminmaxinfo: Option<GetMinmaxInfoCounts>,
}

/// Per-HWND `WM_GETMINMAXINFO` delivery counters (Windows only).
///
/// The fixture subclasses each of its own windows and counts every
/// delivery of `WM_GETMINMAXINFO` to that exact HWND. Windows itself
/// sends this message to a window, so `total` alone proves nothing
/// about who asked. `external_send` counts plain cross-thread
/// candidates: deliveries whose `InSendMessageEx` report is `ISMEX_SEND`
/// without the callback bit - the only shape a foreign query such as
/// the daemon's bounded `SendMessageTimeoutW` can take. Nested and
/// other reports are not reclassified by the witness; false positives
/// are resolved by the README's positive/quiet controls, where any
/// ambiguity rejects the claim. `last_external_send_mono_ms` is the
/// `GetTickCount64` receipt tick of the most recent candidate (0 = none
/// yet): one value, no ring, so a single delivery can be bracketed
/// against independent evidence (for example a PMv2 exit) while a
/// sequence of them stays inconclusive. `last_external_style` is the
/// actual `GWL_STYLE` read at that most recent candidate's receipt
/// (before chaining), not a requested setter state. It is meaningful
/// only when `external_send > 0` and attributes no sender.
/// Totals are cumulative from window creation; compare snapshots
/// around an experiment. Scope: deliveries to this fixture's own
/// HWNDs only. A `Some` value is itself the install witness - there
/// is no separate installed flag.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct GetMinmaxInfoCounts {
    pub total: u64,
    pub external_send: u64,
    pub last_external_send_mono_ms: u64,
    pub last_external_style: i32,
}

/// Full per-window snapshot: requested values beside currently observed ones.
/// `configured` holds the last values handed to the host where the host
/// offers no trustworthy readback; it is explicitly a cache, not an
/// observation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    pub id: String,
    pub pid: u32,
    pub backend: String,
    pub native_handle: String,
    pub title: String,
    pub scale_factor: Option<f64>,
    pub requested: Fields,
    pub configured: Fields,
    pub observed: Observed,
    pub unsupported: Vec<String>,
    /// False after an accepted set until host feedback confirms the values.
    pub settled: bool,
}

/// One entry of an ID-list reply.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WindowResult {
    pub id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldOutcome>,
}

/// Machine-readable server event for subscribers.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Created { id: String, snapshot: Snapshot },
    State { id: String, snapshot: Snapshot },
    Closed { id: String },
    Error { id: Option<String>, message: String },
}

impl Event {
    /// Subscription filter names: "created", "state", "closed", "error", "all".
    pub fn name(&self) -> &'static str {
        match self {
            Event::Created { .. } => "created",
            Event::State { .. } => "state",
            Event::Closed { .. } => "closed",
            Event::Error { .. } => "error",
        }
    }
}

/// Reply envelope. `result` carries the op payload; `error` carries a
/// request-level failure (bad framing, auth, version, unknown op).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reply {
    pub v: u32,
    pub request_id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Reply {
    pub fn ok(request_id: &str, result: serde_json::Value) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            request_id: request_id.to_string(),
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn fail(request_id: &str, message: impl Into<String>) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            request_id: request_id.to_string(),
            ok: false,
            result: None,
            error: Some(message.into()),
        }
    }
}

pub fn reply_to_string(reply: &Reply) -> String {
    serde_json::to_string(reply).unwrap_or_else(|_| {
        r#"{"v":1,"request_id":"","ok":false,"error":"reply encode failed"}"#.to_string()
    })
}

pub fn event_to_string(event: &Event) -> String {
    serde_json::to_string(event).unwrap_or_else(|_| {
        r#"{"event":"error","id":null,"message":"event encode failed"}"#.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_mismatch_keeps_request_id() {
        let err =
            parse_request(r#"{"v":2,"request_id":"r1","nonce":"n","op":"list"}"#).unwrap_err();
        assert_eq!(err.request_id, "r1");
        assert!(err.message.contains("unsupported version"));
    }

    #[test]
    fn unknown_op_is_rejected() {
        let err =
            parse_request(r#"{"v":1,"request_id":"r1","nonce":"n","op":"warp"}"#).unwrap_err();
        assert!(err.message.contains("unknown op"));
    }

    #[test]
    fn missing_nonce_is_rejected() {
        let err = parse_request(r#"{"v":1,"request_id":"r1","op":"list"}"#).unwrap_err();
        assert!(err.message.contains("nonce"));
    }

    #[test]
    fn invalid_json_has_empty_request_id() {
        let err = parse_request("{oops").unwrap_err();
        assert_eq!(err.request_id, "");
    }

    #[test]
    fn batch_rejects_nested_batch() {
        let req = parse_request(
            r#"{"v":1,"request_id":"r","nonce":"n","op":"batch","items":[{"op":"batch","ids":[]}]}"#,
        )
        .unwrap();
        let Op::Batch { items } = req.op else {
            panic!("expected batch")
        };
        assert!(
            batch_item_op(&items[0])
                .unwrap_err()
                .contains("not permitted")
        );
    }

    #[test]
    fn batch_rejects_shutdown_and_subscribe() {
        for op in ["shutdown", "subscribe", "unsubscribe", "bogus"] {
            let item = BatchItem {
                op: op.to_string(),
                windows: vec![],
                ids: vec![],
                patch: Fields::default(),
                modal: None,
            };
            assert!(
                batch_item_op(&item).is_err(),
                "op {op} must be rejected in batch"
            );
        }
    }

    #[test]
    fn pause_ui_duration_boundaries() {
        let pause = |duration_ms: u64| {
            parse_request(&format!(
                r#"{{"v":1,"request_id":"r","nonce":"n","op":"pause_ui","duration_ms":{duration_ms}}}"#
            ))
        };
        // Short band edges and the long band edges are accepted; just
        // outside either band and anywhere in the unplanned middle gap
        // are rejected with the two-band message.
        for duration_ms in [199, 501, 2999, 2000, 10001, 0, u64::MAX] {
            let err = pause(duration_ms).unwrap_err();
            assert!(
                err.message
                    .contains("duration_ms must be 200..=500 or 3000..=10000"),
                "{duration_ms}: {err:?}"
            );
        }
        for duration_ms in [200, 500, 3000, 4500, 10000] {
            let req = pause(duration_ms).unwrap();
            assert_eq!(req.op, Op::PauseUi { duration_ms });
        }
        // The pure predicate agrees with the request-level band, including
        // the numeric caps the long band exists to force (a 2 s hide
        // timeout needs > 2000 ms of unpumped time, and the 10 s cap
        // leaves room for a graceful stop plus a hard-kill adoption).
        assert_eq!(PAUSE_UI_MIN_MS, 200);
        assert_eq!(PAUSE_UI_MAX_MS, 10_000);
        assert!(pause_ui_duration_allowed(3000));
        assert!(pause_ui_duration_allowed(10_000));
        assert!(!pause_ui_duration_allowed(2999));
        assert!(!pause_ui_duration_allowed(10_001));
    }

    #[test]
    fn minmax_counters_serialize_null_when_unavailable() {
        // Non-Windows snapshots keep the honest null: the counters field
        // is present on the wire as null, never omitted and never faked
        // with zeroes.
        let observed = Observed::default();
        let value = serde_json::to_value(&observed).unwrap();
        assert_eq!(value["getminmaxinfo"], serde_json::Value::Null);
        let counts = GetMinmaxInfoCounts {
            total: 4,
            external_send: 1,
            last_external_send_mono_ms: 987_654,
            last_external_style: 0x00C0_0000,
        };
        let value = serde_json::to_value(counts).unwrap();
        assert_eq!(value["total"], 4);
        assert_eq!(value["external_send"], 1);
        assert_eq!(value["last_external_send_mono_ms"], 987_654);
        assert_eq!(value["last_external_style"], 0x00C0_0000);
        // No separate installed flag: `Some` is the install witness.
        assert!(value.get("installed").is_none(), "{value}");
        assert!(value.get("same_thread").is_none(), "{value}");
        assert!(value.get("callback").is_none(), "{value}");
    }

    #[test]
    fn pause_ui_needs_an_integer_duration() {
        // Missing, and present but not an integer.
        for body in [
            r#"{"v":1,"request_id":"r","nonce":"n","op":"pause_ui"}"#,
            r#"{"v":1,"request_id":"r","nonce":"n","op":"pause_ui","duration_ms":"300"}"#,
        ] {
            assert!(parse_request(body).is_err(), "{body}");
        }
    }

    #[test]
    fn batch_rejects_pause_ui() {
        let item = BatchItem {
            op: "pause_ui".to_string(),
            windows: vec![],
            ids: vec![],
            patch: Fields::default(),
            modal: None,
        };
        assert!(batch_item_op(&item).unwrap_err().contains("not permitted"));
    }

    #[test]
    fn set_modal_parses_ids_and_modal() {
        for (modal, want) in [(true, true), (false, false)] {
            let req = parse_request(&format!(
                r#"{{"v":1,"request_id":"r","nonce":"n","op":"set_modal","ids":["a","b"],"modal":{modal}}}"#
            ))
            .unwrap();
            assert_eq!(
                req.op,
                Op::SetModal {
                    ids: vec!["a".to_string(), "b".to_string()],
                    modal: want,
                }
            );
        }
    }

    #[test]
    fn set_modal_needs_ids_and_a_boolean_modal() {
        let empty_ids = parse_request(
            r#"{"v":1,"request_id":"r","nonce":"n","op":"set_modal","ids":[],"modal":true}"#,
        )
        .unwrap_err();
        assert!(
            empty_ids.message.contains("non-empty ids list"),
            "{empty_ids:?}"
        );
        assert_eq!(empty_ids.request_id, "r");
        let missing_modal =
            parse_request(r#"{"v":1,"request_id":"r","nonce":"n","op":"set_modal","ids":["a"]}"#)
                .unwrap_err();
        assert!(
            missing_modal.message.contains("needs modal"),
            "{missing_modal:?}"
        );
        assert!(parse_request(
            r#"{"v":1,"request_id":"r","nonce":"n","op":"set_modal","ids":["a"],"modal":"true"}"#
        )
        .is_err());
        assert!(
            parse_request(r#"{"v":1,"request_id":"r","nonce":"n","op":"set_modal","modal":true}"#)
                .is_err()
        );
    }

    #[test]
    fn batch_set_modal_item_parses_and_needs_fields() {
        let req = parse_request(
            r#"{"v":1,"request_id":"r","nonce":"n","op":"batch","items":[{"op":"set_modal","ids":["a"],"modal":false}]}"#,
        )
        .unwrap();
        let Op::Batch { items } = req.op else {
            panic!("expected batch")
        };
        assert_eq!(
            batch_item_op(&items[0]).unwrap(),
            Op::SetModal {
                ids: vec!["a".to_string()],
                modal: false,
            }
        );
        // Missing modal and empty ids are per-item errors, checked in the
        // same order as the other id-list batch items (ids first).
        let item = BatchItem {
            op: "set_modal".to_string(),
            windows: vec![],
            ids: vec!["a".to_string()],
            patch: Fields::default(),
            modal: None,
        };
        assert!(
            batch_item_op(&item)
                .unwrap_err()
                .contains("batch set_modal item needs modal")
        );
        let item = BatchItem {
            modal: Some(true),
            ..item
        };
        let item = BatchItem {
            ids: vec![],
            ..item
        };
        assert!(
            batch_item_op(&item)
                .unwrap_err()
                .contains("batch set_modal item needs a non-empty ids list")
        );
    }

    #[test]
    fn id_charset_is_restricted() {
        assert!(validate_id("win-1.a_b").is_ok());
        assert!(validate_id("").is_err());
        assert!(validate_id("../escape").is_err());
        assert!(validate_id("with space").is_err());
        assert!(validate_id(&"x".repeat(65)).is_err());
    }

    #[test]
    fn spawn_parent_and_modal_parse() {
        let req = parse_request(
            r#"{"v":1,"request_id":"r","nonce":"n","op":"spawn","windows":[{"id":"child","parent":"root","modal":true}]}"#,
        )
        .unwrap();
        let Op::Spawn { windows } = req.op else {
            panic!("expected spawn")
        };
        assert_eq!(windows[0].fields.parent.as_deref(), Some("root"));
        assert_eq!(windows[0].fields.modal, Some(true));
        // Absent parent/modal stay absent: only the server/host may turn
        // an accepted parent into a configured non-modal relationship.
        let req = parse_request(
            r#"{"v":1,"request_id":"r","nonce":"n","op":"spawn","windows":[{"id":"solo"}]}"#,
        )
        .unwrap();
        let Op::Spawn { windows } = req.op else {
            panic!("expected spawn")
        };
        assert_eq!(windows[0].fields.parent, None);
        assert_eq!(windows[0].fields.modal, None);
    }

    #[test]
    fn parent_id_shape_is_validated() {
        for parent in ["", "bad/id", "with space"] {
            let fields = Fields {
                parent: Some(parent.to_string()),
                ..Fields::default()
            };
            assert!(validate_fields(&fields).is_err(), "{parent:?}");
        }
        let fields = Fields {
            parent: Some("root-1.a".to_string()),
            modal: Some(false),
            ..Fields::default()
        };
        assert!(validate_fields(&fields).is_ok());
    }

    #[test]
    fn conflicting_min_max_is_rejected() {
        let fields = Fields {
            min_size_px: Some([800, 600]),
            max_size_px: Some([640, 480]),
            ..Fields::default()
        };
        assert!(validate_fields(&fields).is_err());
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let err = parse_request(
            r#"{"v":1,"request_id":"r","nonce":"n","op":"set","ids":["a"],"patch":{"bogus":1}}"#,
        )
        .unwrap_err();
        assert!(err.message.contains("invalid set body"));
    }

    #[test]
    fn new_enums_parse_from_snake_case() {
        let req = parse_request(
            r#"{"v":1,"request_id":"r","nonce":"n","op":"set","ids":["a"],"patch":{"window_level":"always_on_top","attention":"critical","theme":"dark","enabled_buttons":["close","minimize"]}}"#,
        )
        .unwrap();
        let Op::Set { patch, .. } = req.op else {
            panic!("expected set");
        };
        assert_eq!(patch.window_level, Some(WindowLevel::AlwaysOnTop));
        assert_eq!(patch.attention, Some(Attention::Critical));
        assert_eq!(patch.theme, Some(Theme::Dark));
        assert_eq!(
            patch.enabled_buttons,
            Some(vec![WindowButton::Close, WindowButton::Minimize])
        );
    }

    #[test]
    fn new_field_validation() {
        assert!(
            validate_fields(&Fields {
                title: Some("has\nnewline".to_string()),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_fields(&Fields {
                title: Some("x".repeat(1024)),
                ..Default::default()
            })
            .is_ok()
        );
        assert!(
            validate_fields(&Fields {
                resize_increments_px: Some([0, 8]),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate_fields(&Fields {
                title: Some("lab-1".to_string()),
                resize_increments_px: Some([8, 8]),
                ..Default::default()
            })
            .is_ok()
        );
    }
}
