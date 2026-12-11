use std::collections::BTreeSet;

use crate::boundary::CoreCommand;
use crate::bounds::{COORDINATE_BOUND, is_opaque_id, valid_carried_point, valid_carried_rect};
use crate::directional::{WindowId, WindowSubject};

use super::{
    AfterShown, AuthorityScope, FocusDirectionalSubject, FocusRequest, HeldScreenRow,
    HeldWindowRow, IntentDesire, MAX_FOCUS_DEPARTING, MAX_FOCUS_MEMBERS, MAX_FOCUS_SELECTED,
    MAX_FOCUS_VIEWS, MAX_IDENTITY_TEXT_BYTES, MAX_INTENT_DESIRED, MAX_METADATA_TEXT_BYTES,
    RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane, ScreenReport, SendSource, WindowFact,
    WorldCommand,
};

/// Feed one identity-bound visibility read into the report digest: the
/// watermark, every presence bit, and every carried fact. Unknown stays
/// distinct from every known value.
/// Structural per-screen checks shared by
/// [`validate_report_v4_reason`](crate::world_report_v4_checks::validate_report_v4_reason)
/// and [`grade_invalid_screens_v4`](crate::world_report_v4_checks::grade_invalid_screens_v4): output id, duplicate output, rect-pair shape,
/// and the complete-topology claim. Scale and identity value checks are NOT
/// included: validation reports them after these, grading treats them as
/// gradable. One policy, two call sites, identical reasons.
///
/// Also shared by the protocol decoder, which must refuse topology
/// violations before holding a row for bad scale, overbound identity, or
/// retired keys: hidden to keep the narrow hold vocabulary the only
/// public surface.
#[doc(hidden)]
pub fn check_screen_structure(
    screen: &ScreenReport,
    seen_outputs: &mut BTreeSet<String>,
) -> Option<&'static str> {
    if !is_opaque_id(&screen.output.0) {
        return Some("screen-id-invalid");
    }
    if !seen_outputs.insert(screen.output.0.clone()) {
        return Some("duplicate-screen");
    }
    match (screen.full_rect, screen.work_area) {
        (Some(full), Some(work)) => {
            if !valid_carried_rect(full.x, full.y, full.w, full.h)
                || !valid_carried_rect(work.x, work.y, work.w, work.h)
            {
                return Some("screen-rect-invalid");
            }
        }
        (None, None) => {}
        _ => return Some("screen-rect-partial"),
    }
    if screen.complete
        && (screen.full_rect.is_none()
            || screen.work_area.is_none()
            || screen
                .full_rect
                .is_some_and(|rect| !valid_carried_rect(rect.x, rect.y, rect.w, rect.h))
            || screen
                .work_area
                .is_some_and(|rect| !valid_carried_rect(rect.x, rect.y, rect.w, rect.h)))
    {
        return Some("screen-complete-invalid");
    }
    None
}

/// True when a screens row is identifiable and its only violations are the
/// gradable v4 scale/metadata values (see
/// [`grade_invalid_screens_v4`](crate::world_report_v4_checks::grade_invalid_screens_v4)).
pub(crate) fn gradable_screen(screen: &ScreenReport) -> bool {
    if !is_opaque_id(&screen.output.0) {
        return false;
    }
    if !screen.scale.is_finite() || screen.scale <= 0.0 {
        return true;
    }
    [
        screen.identity.manufacturer.as_deref(),
        screen.identity.model.as_deref(),
        screen.identity.serial.as_deref(),
        screen.identity.connector.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|field| field.len() > MAX_IDENTITY_TEXT_BYTES)
}

/// Retain one directly constructed invalid screen row as a narrow hold,
/// mirroring the protocol codec's typed held row and diagnostic without
/// fabricating raw wire fields.
pub(crate) fn graded_held_row(screen: &ScreenReport, ordinal: usize) -> HeldScreenRow {
    HeldScreenRow {
        output: screen.output.clone(),
        ordinal,
        diagnostic: RowDiagnostic {
            scope: AuthorityScope::Output(screen.output.clone()),
            row: RowDiagnosticLane::Screen,
            id: Some(screen.output.0.clone()),
            kind: RowDiagnosticKind::InvalidFact,
        },
    }
}

/// Structural per-window checks shared by [`validate_report_v4_reason`](crate::world_report_v4_checks::validate_report_v4_reason) and
/// the window graders: lifetime id, output id shape, duplicate lifetime,
/// and rect-pair shape. An unknown `out` (valid id naming no live screen)
/// is valid here: the engine retains the prior home and holds the scope,
/// never guessing the current output. Metadata bounds, visibility/lastWrite
/// shape, owner/parent/native/process grammars, and closed-overlap are NOT
/// included: validation reports those after these, grading treats the
/// gradable subset as holds. One policy, three call sites, identical
/// reasons.
///
/// Also shared by the protocol decoder, which must refuse id/duplicate/rect
/// violations before holding a row for bad metadata, retired keys, or
/// conflicting facts: hidden to keep the narrow hold vocabulary the only
/// public surface.
#[doc(hidden)]
pub fn check_window_structure(
    fact: &WindowFact,
    seen_windows: &mut BTreeSet<String>,
) -> Option<&'static str> {
    if !is_opaque_id(&fact.window.0) {
        return Some("window-id-invalid");
    }
    if let Some(out) = fact.output.as_ref()
        && !is_opaque_id(&out.0)
    {
        return Some("window-id-invalid");
    }
    if !seen_windows.insert(fact.window.0.clone()) {
        return Some("duplicate-window");
    }
    if let Some(rect) = fact.rect
        && !valid_carried_rect(rect.x, rect.y, rect.w, rect.h)
    {
        return Some("window-rect-invalid");
    }
    None
}

/// Hidden structural id violations masked inside a gradable row: bad
/// owner/parent references or a bad native workspace id. These refuse the
/// whole report like other id shapes; they are never graded to a hold even
/// when the same row also carries overbound text or a bad process id.
pub(crate) fn hidden_window_id_violation(fact: &WindowFact) -> bool {
    for id in [&fact.owner, &fact.parent].into_iter().flatten() {
        if !is_opaque_id(&id.0) {
            return true;
        }
    }
    if let Some(native) = fact.native_workspace.as_deref()
        && !is_opaque_id(native)
    {
        return true;
    }
    false
}

/// True when a window row is identifiable and its only violations are the
/// gradable v4 value failures (metadata text over
/// [`MAX_METADATA_TEXT_BYTES`] UTF-8 bytes, or a non-grammatical optional
/// process id). Structural violations (bad ids, duplicates, geometry)
/// still refuse: grading re-runs [`validate_report_v4_reason`](crate::world_report_v4_checks::validate_report_v4_reason) on the
/// normalized report and returns `None` unless it passes.
pub(crate) fn gradable_window(fact: &WindowFact) -> bool {
    if !is_opaque_id(&fact.window.0) {
        return false;
    }
    if let Some(out) = fact.output.as_ref()
        && !is_opaque_id(&out.0)
    {
        return false;
    }
    // Hidden id violations are never gradable: grading them would erase
    // the refusal that validation reports for the same row.
    if hidden_window_id_violation(fact) {
        return false;
    }
    if [
        fact.role.as_deref(),
        fact.app_id.as_deref(),
        fact.executable.as_deref(),
        fact.class.as_deref(),
        fact.title.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|field| field.len() > MAX_METADATA_TEXT_BYTES)
    {
        return true;
    }
    if let Some(process) = fact.process_id.as_deref()
        && !crate::connection::valid_process_identity_text(process)
    {
        return true;
    }
    false
}

/// Retain one directly constructed invalid window row as a narrow hold,
/// mirroring the protocol codec's typed held row and diagnostic without
/// fabricating raw wire fields: a diagnostic only for the row's actual
/// reported output, never a fabricated scope.
pub(crate) fn graded_held_window_row(fact: &WindowFact, ordinal: usize) -> HeldWindowRow {
    HeldWindowRow {
        window: fact.window.clone(),
        ordinal,
        output: fact.output.clone(),
        has_native_workspace: fact
            .native_workspace
            .as_deref()
            .is_some_and(|id| !id.is_empty()),
        diagnostic: fact.output.as_ref().map(|out| RowDiagnostic {
            scope: AuthorityScope::Output(out.clone()),
            row: RowDiagnosticLane::Window,
            id: Some(fact.window.0.clone()),
            kind: RowDiagnosticKind::InvalidFact,
        }),
        kind: RowDiagnosticKind::InvalidFact,
    }
}

/// True when a window row contradicts the connection's unavailable facts: a
/// listed-unavailable classification input carried non-null. Required
/// identity/geometry/visibility inputs (win, out, rect, hints, visibility,
/// lastWrite, fullscreen/maximized/sticky/minimized state, nativeWs,
/// fullscreen/layer ownership and suppression support) are never waived by
/// this list and never conflict. Sticky contradicts separately: without
/// `nativeSticky` support any non-null sticky (false or true) conflicts.
pub(crate) fn conflicting_window(
    fact: &WindowFact,
    unavailable: &[crate::connection::FactName],
    native_sticky_supported: bool,
    maximize_supported: bool,
) -> bool {
    if !native_sticky_supported && fact.sticky.is_some() {
        return true;
    }
    if !maximize_supported && fact.maximized.is_some() {
        return true;
    }
    use crate::connection::FactName;
    unavailable.iter().any(|name| match name {
        FactName::Privileged => fact.privileged.is_some(),
        FactName::Managed => fact.managed.is_some(),
        FactName::AcceptsInput => fact.accepts_input.is_some(),
        FactName::ActivationInhibited => fact.activation_inhibited.is_some(),
        FactName::ToolWindow => fact.tool_window.is_some(),
        FactName::Owned => fact.owned.is_some(),
        FactName::Transient => fact.transient.is_some(),
        FactName::Modal => fact.modal.is_some(),
        FactName::Resizable => fact.resizable.is_some(),
        FactName::Above => fact.above.is_some(),
        FactName::Below => fact.below.is_some(),
        FactName::Owner => fact.owner.is_some(),
        FactName::Parent => fact.parent.is_some(),
        FactName::Role => fact.role.is_some(),
        FactName::AppId => fact.app_id.is_some(),
        FactName::Executable => fact.executable.is_some(),
        FactName::ProcessId => fact.process_id.is_some(),
        FactName::Class => fact.class.is_some(),
        FactName::Title => fact.title.is_some(),
        FactName::ActivationPolicy => fact.activation_policy.is_some(),
        FactName::Layer => fact.layer.is_some(),
        FactName::ShellSurface => fact.shell_surface.is_some(),
    })
}

/// Name the failed outbound retained intent-desire check in fixed vocabulary
/// (never payload bytes): `None` when every desired row is publishable,
/// otherwise the static reason token the engine carries as its rejection
/// message under kind `snapshot-invalid`.
///
/// Validates the `intentDesired` outbound lane (section cap
/// [`MAX_INTENT_DESIRED`], opaque subject ids, duplicate subjects). Typed
/// values are always canonically encodable within
/// [`crate::intent_data::MAX_INTENT_DATA_BYTES`], so no byte verdict arises
/// here; the exact writer stays the commit backstop. The canonical v4 writer
/// `encode_reply_v4` in the protocol crate spells whatever rows it is given
/// and stays unchecked: callers must prove this helper is `None` before
/// encoding (the engine publication gate does).
#[must_use]
pub fn validate_intent_desired_reason(writes: &[IntentDesire]) -> Option<&'static str> {
    if writes.len() > MAX_INTENT_DESIRED {
        return Some("section-over-cap");
    }
    let mut seen = std::collections::BTreeSet::new();
    for write in writes {
        if !is_opaque_id(&write.win.0) {
            return Some("window-id-invalid");
        }
        if !seen.insert(write.win.0.clone()) {
            return Some("duplicate-intent-desire");
        }
    }
    None
}

/// Name the failed outbound `afterShown` section-cap check in fixed
/// vocabulary (never payload bytes): `None` when the nullable projection
/// fits every frozen lane cap, otherwise the static reason token the
/// engine carries as its rejection message under kind `snapshot-invalid`
/// (mirroring the protocol `encode_after_shown_v4`/`decode_after_shown`
/// caps). Caps only: no duplicate, subset, or id-shape checks here; the
/// frozen projection is already exact and never truncated.
#[must_use]
pub fn validate_after_shown_reason(shown: &Option<AfterShown>) -> Option<&'static str> {
    let shown = shown.as_ref()?;
    if shown.members.len() > MAX_FOCUS_MEMBERS {
        return Some("focus-members-over-cap");
    }
    if shown.views.len() > MAX_FOCUS_VIEWS {
        return Some("focus-views-over-cap");
    }
    if shown.selected.len() > MAX_FOCUS_SELECTED {
        return Some("focus-selected-over-cap");
    }
    if shown.departing.len() > MAX_FOCUS_DEPARTING {
        return Some("focus-departing-over-cap");
    }
    None
}

/// Name the failed outbound focus-request lane check in fixed vocabulary:
/// `None` when absent or when its nullable `afterShown` projection fits
/// every cap, otherwise the `afterShown` cap token. Thin wrapper over
/// [`validate_after_shown_reason`]; cause/correlation checks stay with the
/// codec.
#[must_use]
pub fn validate_focus_request_reason(request: &Option<FocusRequest>) -> Option<&'static str> {
    let request = request.as_ref()?;
    validate_after_shown_reason(&request.after_shown)
}

/// Validate one send source: explicit outputs carry opaque ids, implicit
/// variants are always well-formed (resolution refuses unknown sources
/// without inventing focus).
#[must_use]
pub fn valid_send_source(source: &SendSource) -> bool {
    match source {
        SendSource::Explicit(output) => is_opaque_id(&output.0),
        SendSource::HomeThenAction => true,
    }
}

/// Validate one world command: every carried id is opaque, every direction
/// token is in a closed vocabulary, every index/delta is in range, and
/// every rect/coordinate is within carried bounds.
#[must_use]
fn valid_window_subject(subject: &WindowSubject) -> bool {
    match subject {
        WindowSubject::Window(window) => is_opaque_id(&window.0),
        WindowSubject::CurrentFocus => true,
    }
}

#[must_use]
pub fn valid_command(command: &WorldCommand) -> bool {
    match command {
        WorldCommand::Focus { window, direction } => {
            valid_window_subject(window)
                && (matches!(window, WindowSubject::CurrentFocus) || direction.is_some())
        }
        WorldCommand::Send {
            window,
            target_output,
            target_workspace,
            ..
        } => {
            valid_window_subject(window)
                && is_opaque_id(&target_output.0)
                && is_opaque_id(&target_workspace.0)
        }
        WorldCommand::SwitchView { output, workspace }
        | WorldCommand::SelectWorkspace { output, workspace } => {
            is_opaque_id(&output.0) && is_opaque_id(&workspace.0)
        }
        WorldCommand::SelectNumbered { output, index } => {
            output.as_ref().is_none_or(|out| is_opaque_id(&out.0)) && (1..=9).contains(index)
        }
        WorldCommand::SelectRelative { output, delta } => {
            output.as_ref().is_none_or(|out| is_opaque_id(&out.0)) && (*delta == -1 || *delta == 1)
        }
        WorldCommand::SelectPrevious { output } | WorldCommand::SelectTrailing { output } => {
            output.as_ref().is_none_or(|out| is_opaque_id(&out.0))
        }
        WorldCommand::SendRelative {
            window,
            source,
            delta,
            ..
        } => {
            valid_window_subject(window)
                && valid_send_source(source)
                && (*delta == -1 || *delta == 1)
        }
        WorldCommand::SendNumbered {
            window,
            source,
            index,
            ..
        } => valid_window_subject(window) && valid_send_source(source) && *index <= 9,
        WorldCommand::SetWorkspaceTiling {
            output, workspace, ..
        }
        | WorldCommand::ToggleWorkspaceTiling { output, workspace } => {
            is_opaque_id(&output.0) && is_opaque_id(&workspace.0)
        }
        WorldCommand::MigrateWorkspace {
            source_output,
            target_output,
            workspace,
        } => {
            is_opaque_id(&source_output.0)
                && is_opaque_id(&target_output.0)
                && is_opaque_id(&workspace.0)
                && source_output != target_output
        }
        WorldCommand::FocusDirectional { window, .. } => match window {
            FocusDirectionalSubject::Window(id) => is_opaque_id(&id.0),
            FocusDirectionalSubject::CurrentFocus | FocusDirectionalSubject::NoFocus => true,
        },
        WorldCommand::MoveDirectional { window, .. }
        | WorldCommand::SendDirectional { window, .. }
        | WorldCommand::ToggleMaximize { window }
        | WorldCommand::SetSticky { window, .. }
        | WorldCommand::ToggleSticky { window }
        | WorldCommand::SetFullscreen { window, .. }
        | WorldCommand::ToggleFullscreen { window } => valid_window_subject(window),
        WorldCommand::MigrateDirectional { .. } => true,
        WorldCommand::Operation(command) => valid_operation(command),
    }
}

/// True when this command carries an execution-time canonical focus subject
/// (`win:{"currentFocus":true}`).
#[must_use]
pub fn is_current_focus_command(command: &WorldCommand) -> bool {
    command.is_current_focus()
}

/// True when one queued command can replace a retained intent target: `SetSticky`,
/// `ToggleSticky`, or the sticky-clearing `ToggleFloat`, explicit or
/// execution-time. Every other command reserves nothing.
#[must_use]
pub fn is_intent_save_command_v4(command: &WorldCommand) -> bool {
    matches!(
        command,
        WorldCommand::SetSticky { .. }
            | WorldCommand::ToggleSticky { .. }
            | WorldCommand::Operation(CoreCommand::ToggleFloat { .. })
    )
}

impl WorldCommand {
    /// True when this command carries an execution-time canonical focus subject
    /// (`win:{"currentFocus":true}`).
    #[must_use]
    pub fn is_current_focus(&self) -> bool {
        matches!(
            self,
            Self::Focus {
                window: WindowSubject::CurrentFocus,
                ..
            } | Self::Send {
                window: WindowSubject::CurrentFocus,
                ..
            } | Self::SendRelative {
                window: WindowSubject::CurrentFocus,
                ..
            } | Self::SendNumbered {
                window: WindowSubject::CurrentFocus,
                ..
            } | Self::FocusDirectional {
                window: FocusDirectionalSubject::CurrentFocus,
                ..
            } | Self::MoveDirectional {
                window: WindowSubject::CurrentFocus,
                ..
            } | Self::SendDirectional {
                window: WindowSubject::CurrentFocus,
                ..
            } | Self::ToggleMaximize {
                window: WindowSubject::CurrentFocus,
            } | Self::SetSticky {
                window: WindowSubject::CurrentFocus,
                ..
            } | Self::ToggleSticky {
                window: WindowSubject::CurrentFocus,
            } | Self::SetFullscreen {
                window: WindowSubject::CurrentFocus,
                ..
            } | Self::ToggleFullscreen {
                window: WindowSubject::CurrentFocus,
            } | Self::Operation(
                CoreCommand::ToggleFloat {
                    window: WindowSubject::CurrentFocus,
                    ..
                } | CoreCommand::ToggleOrientation {
                    window: WindowSubject::CurrentFocus,
                } | CoreCommand::Resize {
                    window: WindowSubject::CurrentFocus,
                    ..
                },
            )
        )
    }

    /// Resolve an execution-time canonical focus subject once for both
    /// bookkeeping and dispatch. Returns `None` when this command does not
    /// carry `CurrentFocus` (callers borrow `self` directly).
    #[must_use]
    pub fn resolve_current_focus(&self, window: WindowId) -> Option<Self> {
        match self {
            Self::Focus {
                window: WindowSubject::CurrentFocus,
                direction,
            } => Some(Self::Focus {
                window: WindowSubject::Window(window),
                direction: *direction,
            }),
            Self::Send {
                window: WindowSubject::CurrentFocus,
                target_output,
                target_workspace,
                follow,
            } => Some(Self::Send {
                window: WindowSubject::Window(window),
                target_output: target_output.clone(),
                target_workspace: target_workspace.clone(),
                follow: *follow,
            }),
            Self::SendRelative {
                window: WindowSubject::CurrentFocus,
                source,
                delta,
                follow,
            } => Some(Self::SendRelative {
                window: WindowSubject::Window(window),
                source: source.clone(),
                delta: *delta,
                follow: *follow,
            }),
            Self::SendNumbered {
                window: WindowSubject::CurrentFocus,
                source,
                index,
                follow,
            } => Some(Self::SendNumbered {
                window: WindowSubject::Window(window),
                source: source.clone(),
                index: *index,
                follow: *follow,
            }),
            Self::FocusDirectional {
                window: FocusDirectionalSubject::CurrentFocus,
                direction,
            } => Some(Self::FocusDirectional {
                window: FocusDirectionalSubject::Window(window),
                direction: *direction,
            }),
            Self::MoveDirectional {
                window: WindowSubject::CurrentFocus,
                direction,
                same_axis,
            } => Some(Self::MoveDirectional {
                window: WindowSubject::Window(window),
                direction: *direction,
                same_axis: *same_axis,
            }),
            Self::SendDirectional {
                window: WindowSubject::CurrentFocus,
                direction,
                follow,
            } => Some(Self::SendDirectional {
                window: WindowSubject::Window(window),
                direction: *direction,
                follow: *follow,
            }),
            Self::ToggleMaximize {
                window: WindowSubject::CurrentFocus,
            } => Some(Self::ToggleMaximize {
                window: WindowSubject::Window(window),
            }),
            Self::SetSticky {
                window: WindowSubject::CurrentFocus,
                value,
            } => Some(Self::SetSticky {
                window: WindowSubject::Window(window),
                value: *value,
            }),
            Self::ToggleSticky {
                window: WindowSubject::CurrentFocus,
            } => Some(Self::ToggleSticky {
                window: WindowSubject::Window(window),
            }),
            Self::SetFullscreen {
                window: WindowSubject::CurrentFocus,
                value,
            } => Some(Self::SetFullscreen {
                window: WindowSubject::Window(window),
                value: *value,
            }),
            Self::ToggleFullscreen {
                window: WindowSubject::CurrentFocus,
            } => Some(Self::ToggleFullscreen {
                window: WindowSubject::Window(window),
            }),
            Self::Operation(core) => {
                let resolved_core = match core {
                    CoreCommand::ToggleFloat {
                        window: WindowSubject::CurrentFocus,
                        float_rect,
                    } => CoreCommand::ToggleFloat {
                        window: WindowSubject::Window(window),
                        float_rect: *float_rect,
                    },
                    CoreCommand::ToggleOrientation {
                        window: WindowSubject::CurrentFocus,
                    } => CoreCommand::ToggleOrientation {
                        window: WindowSubject::Window(window),
                    },
                    CoreCommand::Resize {
                        window: WindowSubject::CurrentFocus,
                        direction,
                        mode,
                        press_index,
                    } => CoreCommand::Resize {
                        window: WindowSubject::Window(window),
                        direction: *direction,
                        mode: *mode,
                        press_index: *press_index,
                    },
                    _ => return None,
                };
                Some(Self::Operation(resolved_core))
            }
            _ => None,
        }
    }
}

/// Validate one operation payload without executing it.
#[must_use]
pub fn valid_operation(command: &CoreCommand) -> bool {
    match command {
        CoreCommand::Reconcile | CoreCommand::UpdateGaps | CoreCommand::ReleaseDomain => true,
        CoreCommand::Move { window, .. } | CoreCommand::Focus { window, .. } => {
            is_opaque_id(&window.0)
        }
        CoreCommand::Resize { window, .. } => valid_window_subject(window),
        CoreCommand::PointerResize {
            window,
            boundary,
            second,
            ..
        } => {
            is_opaque_id(&window.0)
                && (-COORDINATE_BOUND..=COORDINATE_BOUND).contains(boundary)
                && second.is_none_or(|(_, b)| (-COORDINATE_BOUND..=COORDINATE_BOUND).contains(&b))
        }
        CoreCommand::ToggleFloat { window, float_rect } => {
            valid_window_subject(window)
                && float_rect.is_none_or(|r| valid_carried_rect(r.x, r.y, r.w, r.h))
        }
        CoreCommand::ToggleOrientation { window } => valid_window_subject(window),
        CoreCommand::SendToWorkspace {
            window,
            target_output,
            target_workspace,
            ..
        }
        | CoreCommand::SendToOutput {
            window,
            target_output,
            target_workspace,
            ..
        } => {
            is_opaque_id(&window.0)
                && is_opaque_id(&target_output.0)
                && is_opaque_id(&target_workspace.0)
        }
        CoreCommand::MigrateWorkspace { .. } => true,
        CoreCommand::DragDrop {
            window,
            x,
            y,
            source,
            ..
        }
        | CoreCommand::DragPreview {
            window,
            x,
            y,
            source,
            ..
        } => {
            is_opaque_id(&window.0)
                && valid_carried_point(*x, *y)
                && source
                    .as_ref()
                    .is_none_or(|key| is_opaque_id(&key.output.0) && is_opaque_id(&key.workspace.0))
        }
    }
}
