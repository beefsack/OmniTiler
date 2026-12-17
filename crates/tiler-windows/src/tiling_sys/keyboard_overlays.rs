#![forbid(unsafe_code)]

/// Core-result labels for one world-owned state toggle. The closed
/// [`tiler_core::world_report::CommandResult`] speaks first (a maximize
/// direction or a typed refusal), then the published state target names the
/// fullscreen/sticky direction, and an absent reply is a dispatch refusal,
/// never a guessed direction.
pub(super) fn state_toggle_labels(
    reply: Option<&super::world_tick::WorldCommandOutcome>,
    window: &str,
    property: tiler_core::world_report::StateProperty,
    toggle: &'static str,
) -> (&'static str, &'static str) {
    let Some(reply) = reply else {
        return ("dispatch-refused", toggle);
    };
    if let Some(result) = reply.result.as_ref() {
        return match result {
            tiler_core::world_report::CommandResult::Maximize { maximized, .. } => {
                let direction = if *maximized { "maximized" } else { "restored" };
                (direction, direction)
            }
            tiler_core::world_report::CommandResult::Rejected { .. } => ("rejected", toggle),
            _ => ("accepted", toggle),
        };
    }
    let value = reply
        .reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .and_then(|row| row.state.iter().find(|target| target.property == property))
        .map(|target| target.value);
    match (property, value) {
        (tiler_core::world_report::StateProperty::Fullscreen, Some(true)) => {
            ("accepted", "fullscreen")
        }
        (tiler_core::world_report::StateProperty::Fullscreen, Some(false)) => {
            ("accepted", "restored")
        }
        (tiler_core::world_report::StateProperty::Sticky, Some(true)) => ("accepted", "sticky-on"),
        (tiler_core::world_report::StateProperty::Sticky, Some(false)) => {
            ("accepted", "sticky-off")
        }
        _ => ("accepted", toggle),
    }
}
