//! Shared logical-workspace read queries over
//! [`WorldState`](crate::world_engine::WorldState): the single body behind
//! both the adapter-facing `WorldEngine` projections and the
//! `WorldTransaction` reads, so the two surfaces cannot drift.

use crate::directional::{OutputId, WindowId};
use crate::session::DomainKey;
use crate::world_engine::WorldState;
use crate::world_report::TilingMode;

impl WorldState {
    pub(crate) fn logical_outputs(&self) -> Vec<String> {
        let mut out: Vec<String> = self.workspace.mapping.keys().cloned().collect();
        out.sort();
        out
    }

    pub(crate) fn logical_ring(&self, output: &str) -> Vec<String> {
        self.workspace
            .mapping
            .get(output)
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn logical_view(&self, output: &str) -> Option<String> {
        self.workspace.views.get(output).cloned()
    }

    pub(crate) fn logical_tiling(&self, output: &str, workspace: &str) -> TilingMode {
        let key = DomainKey {
            output: OutputId(output.to_owned()),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        };
        self.workspace
            .tiling
            .get(&key)
            .copied()
            .unwrap_or(TilingMode::Tiled)
    }

    pub(crate) fn logical_members(&self, output: &str, workspace: &str) -> Vec<WindowId> {
        let mut out: Vec<WindowId> = self
            .workspace
            .members
            .iter()
            .filter(|(_, state)| {
                state.home.output.0 == output && state.home.workspace.0 == workspace
            })
            .map(|(window, _)| window.clone())
            .collect();
        out.sort();
        out
    }

    pub(crate) fn adapter_homing(&self, window: &WindowId) -> Option<(String, String)> {
        self.workspace
            .members
            .get(window)
            .map(|state| (state.home.output.0.clone(), state.home.workspace.0.clone()))
    }

    pub(crate) fn logical_members_all(&self) -> Vec<WindowId> {
        let mut out: Vec<WindowId> = self.workspace.members.keys().cloned().collect();
        out.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directional::WorkspaceId;
    use crate::world_engine::WorldEngine;
    use crate::world_members::MemberState;

    fn homed(output: &str, workspace: &str) -> MemberState {
        MemberState {
            home: DomainKey {
                output: OutputId(output.to_owned()),
                workspace: WorkspaceId(workspace.to_owned()),
            },
            floating: false,
            minimized: false,
            geometry: None,
        }
    }

    #[test]
    fn engine_and_transaction_queries_agree_and_is_ready_keeps_its_gate() {
        let mut engine = WorldEngine::new("gen-1").expect("valid generation");
        engine.world.workspace.mapping.insert(
            "out-b".to_owned(),
            vec!["ws-2".to_owned(), "ws-1".to_owned()],
        );
        engine.world.workspace.mapping.insert(
            "out-a".to_owned(),
            vec!["ws-1".to_owned(), "ws-3".to_owned()],
        );
        engine
            .world
            .workspace
            .views
            .insert("out-a".to_owned(), "ws-1".to_owned());
        engine.world.workspace.tiling.insert(
            DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId("ws-1".to_owned()),
            },
            TilingMode::Floating,
        );
        for (window, state) in [
            ("win-b", homed("out-a", "ws-1")),
            ("win-a", homed("out-a", "ws-1")),
            ("win-c", homed("out-b", "ws-2")),
        ] {
            engine
                .world
                .workspace
                .members
                .insert(WindowId(window.to_owned()), state);
        }

        let expected_outputs = vec!["out-a".to_owned(), "out-b".to_owned()];
        assert_eq!(engine.logical_outputs(), expected_outputs);
        assert_eq!(
            engine.logical_ring("out-b"),
            vec!["ws-2".to_owned(), "ws-1".to_owned()]
        );
        assert!(engine.logical_ring("out-zzz").is_empty());
        assert_eq!(engine.logical_view("out-a"), Some("ws-1".to_owned()));
        assert_eq!(engine.logical_view("out-zzz"), None);
        assert_eq!(engine.logical_tiling("out-a", "ws-1"), TilingMode::Floating);
        assert_eq!(engine.logical_tiling("out-a", "ws-3"), TilingMode::Tiled);
        assert_eq!(
            engine.logical_members("out-a", "ws-1"),
            vec![WindowId("win-a".to_owned()), WindowId("win-b".to_owned())]
        );
        assert!(engine.logical_members("out-a", "ws-3").is_empty());
        assert_eq!(
            engine.adapter_homing(&WindowId("win-c".to_owned())),
            Some(("out-b".to_owned(), "ws-2".to_owned()))
        );
        assert_eq!(engine.adapter_homing(&WindowId("ghost".to_owned())), None);
        assert_eq!(
            engine.logical_members_all(),
            vec![
                WindowId("win-a".to_owned()),
                WindowId("win-b".to_owned()),
                WindowId("win-c".to_owned()),
            ]
        );

        let tx_results = engine.tx_ro(|tx| {
            (
                tx.logical_outputs(),
                tx.logical_ring("out-b"),
                tx.logical_ring("out-zzz"),
                tx.logical_view("out-a"),
                tx.logical_view("out-zzz"),
                tx.logical_tiling("out-a", "ws-1"),
                tx.logical_tiling("out-a", "ws-3"),
                tx.logical_members("out-a", "ws-1"),
                tx.logical_members("out-a", "ws-3"),
                tx.adapter_homing(&WindowId("win-c".to_owned())),
                tx.adapter_homing(&WindowId("ghost".to_owned())),
            )
        });
        assert_eq!(
            tx_results,
            (
                expected_outputs,
                vec!["ws-2".to_owned(), "ws-1".to_owned()],
                Vec::<String>::new(),
                Some("ws-1".to_owned()),
                None,
                TilingMode::Floating,
                TilingMode::Tiled,
                vec![WindowId("win-a".to_owned()), WindowId("win-b".to_owned())],
                Vec::<WindowId>::new(),
                Some(("out-b".to_owned(), "ws-2".to_owned())),
                None,
            )
        );

        // Preserved divergence: the engine reads the latched flag alone,
        // while a transaction also requires accepted initial settings.
        assert!(!engine.is_ready());
        assert!(!engine.tx_ro(|tx| tx.is_ready()));
        engine.world.ready_latched = true;
        assert!(engine.is_ready());
        assert!(!engine.tx_ro(|tx| tx.is_ready()));
        engine.connection.initial_settings_accepted = true;
        assert!(engine.tx_ro(|tx| tx.is_ready()));
    }
}
