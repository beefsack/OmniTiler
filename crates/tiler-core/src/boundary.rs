//! Serde-free typed command vocabulary.
//!
//! Portable command carriers over adapter-normalized integer geometry only: no
//! transport, JSON, platform, or process imports.
//! This module owns no retained state.

use crate::directional::{Direction, ResizeSelector, SameAxisMove, WindowId, WindowSubject};
use crate::geometry::Rect;

/// Typed command carrier for the live core operations: move, resize,
/// toggle-float, and toggle-orientation. Payloads carry typed directions
/// and closed resize selectors decoded at the wire boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreCommand {
    Move {
        window: WindowId,
        direction: Direction,
        cross_output_transfer: bool,
        /// R-MOV-03 same-axis mode: required on the wire at the protocol
        /// boundary; native adapters constructing events directly pass their
        /// default.
        same_axis_move: SameAxisMove,
    },
    Resize {
        window: WindowSubject,
        direction: Direction,
        mode: ResizeSelector,
        press_index: u32,
    },
    ToggleFloat {
        window: WindowSubject,
        float_rect: Option<Rect>,
    },
    ToggleOrientation {
        window: WindowSubject,
    },
}

impl CoreCommand {
    /// Wire `op` token for this command.
    #[must_use]
    pub const fn op(&self) -> &'static str {
        match self {
            Self::Move { .. } => "move",
            Self::Resize { .. } => "resize",
            Self::ToggleFloat { .. } => "toggle-float",
            Self::ToggleOrientation { .. } => "toggle-orientation",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_live_ops_have_distinct_wire_tokens() {
        use std::collections::HashSet;
        let commands = [
            CoreCommand::Move {
                window: WindowId::from("w"),
                direction: Direction::Left,
                cross_output_transfer: true,
                same_axis_move: SameAxisMove::GroupWithNeighbor,
            },
            CoreCommand::Resize {
                window: WindowSubject::Window(WindowId::from("w")),
                direction: Direction::Left,
                mode: ResizeSelector::Inwards,
                press_index: 0,
            },
            CoreCommand::ToggleFloat {
                window: WindowSubject::Window(WindowId::from("w")),
                float_rect: None,
            },
            CoreCommand::ToggleOrientation {
                window: WindowSubject::Window(WindowId::from("w")),
            },
        ];
        let ops: HashSet<&str> = commands.iter().map(CoreCommand::op).collect();
        assert_eq!(ops.len(), 4);
    }
}
