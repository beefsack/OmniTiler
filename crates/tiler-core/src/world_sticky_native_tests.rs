//! Native sticky command production and state publication.

use crate::boundary::CoreCommand;
use crate::connection::RawSettingValue;
use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::intent_data::{IntentData, encode_intent_data};
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    AttemptOutcome, CommandRejectKind, IntentDesire, IntentRecord, ScopeAuthority, StateProperty,
    WorldCommand, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, desire, fact, float_fact, report_full, screen,
};

fn bootstrap(windows: Vec<crate::world_report::WindowFact>) -> WorldReportV4 {
    report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        "",
        None,
        None,
    )
}

fn cmd(
    seq: u64,
    command_seq: u64,
    windows: Vec<crate::world_report::WindowFact>,
    command: WorldCommand,
) -> WorldReportV4 {
    report_full(
        seq,
        seq,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        "",
        Some(command_seq),
        Some(command),
    )
}

fn observe(seq: u64, windows: Vec<crate::world_report::WindowFact>) -> WorldReportV4 {
    report_full(
        seq,
        seq,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        "",
        None,
        None,
    )
}

fn set_sticky(window: &str, value: bool) -> WorldCommand {
    WorldCommand::SetSticky {
        window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
        value,
    }
}

fn toggle_float(window: &str) -> WorldCommand {
    WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
            window.to_owned(),
        )),
        float_rect: None,
    })
}

fn toggle_float_rect(window: &str, rect: Rect) -> WorldCommand {
    WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
            window.to_owned(),
        )),
        float_rect: Some(rect),
    })
}

/// Raw v4 `appRules` float leaf for the synthetic facts' class.
fn float_rule_leaf() -> RawSettingValue {
    RawSettingValue::Array(vec![RawSettingValue::Object(vec![
        (
            "key".to_owned(),
            RawSettingValue::Object(vec![
                (
                    "kind".to_owned(),
                    RawSettingValue::String("class".to_owned()),
                ),
                (
                    "value".to_owned(),
                    RawSettingValue::String("Synthetic".to_owned()),
                ),
            ]),
        ),
        (
            "action".to_owned(),
            RawSettingValue::String("float".to_owned()),
        ),
    ])])
}

fn set_app_rules(engine: &mut WorldEngine, revision: u64, leaf: RawSettingValue) {
    engine
        .apply_test_settings(revision, vec![("appRules".to_owned(), leaf)])
        .expect("appRules settings accepted");
}

fn rule_only_marker(engine: &WorldEngine, win: &str) -> bool {
    engine
        .world
        .intent
        .live_rule_only_sticky
        .contains(&WindowId(win.to_owned()))
}

fn native_engine() -> WorldEngine {
    WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation")
}

fn binding_value(engine: &WorldEngine, window: &str) -> Option<bool> {
    engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId(window.to_owned()), StateProperty::Sticky))
        .map(|binding| binding.target.value)
}

fn target_row(
    reply: &crate::world_report::WorldReplyV4,
    window: &str,
) -> Option<(bool, ScopeAuthority, Option<u64>)> {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime == WindowId(window.to_owned()))
        .and_then(|row| {
            row.state
                .iter()
                .find(|target| target.property == StateProperty::Sticky)
                .map(|target| (target.value, target.authority, target.command_seq))
        })
}

#[test]
fn native_on_from_tile_records_false_prior_and_floats() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&false)
    );
    let save = reply.intent_desired.first().expect("one save");
    assert_eq!(
        (*save.data.as_ref().expect("bytes")),
        IntentData::new(Some(true), Some(false))
    );
    let (value, authority, seq) = target_row(&reply, "win-a").expect("sticky target");
    assert_eq!((value, seq), (true, Some(1)));
    assert_eq!(authority, ScopeAuthority::Controlled);
    assert!(reply.windows.iter().all(|row| row.visibility.is_none()));
}

#[test]
fn native_sticky_on_from_tile_takes_centered_sixty_percent_placement() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let (value, authority, seq) = target_row(&reply, "win-a").expect("sticky target");
    assert_eq!((value, seq), (true, Some(1)));
    assert_eq!(authority, ScopeAuthority::Controlled);
    // Same intentional-float placement as the ordinary float toggle over
    // the 800x560 work area: centered 60% fallback over the inset work
    // area, never the tile frame.
    let expected = Rect {
        x: 165,
        y: 117,
        w: 470,
        h: 326,
    };
    let row = desire(&reply, "win-a");
    assert!(row.floating, "sticky floats: {row:?}");
    assert_eq!(
        row.effective_frame,
        Some(expected),
        "centered placement: {row:?}"
    );
    assert_eq!(
        row.frame_operation.as_deref(),
        Some("op-1"),
        "one-shot placement token: {row:?}"
    );
    let id = WindowId("win-a".to_owned());
    let key = engine
        .world
        .layout
        .domain_keys()
        .into_iter()
        .next()
        .expect("domain");
    assert_eq!(
        engine.world.layout.exception_float_geometry(&key, &id),
        Some(expected)
    );
    assert_eq!(
        engine.world.layout.retained_float_geometry(&key, &id),
        Some(expected)
    );
    // GNOME handoff: the placement authority is `Untouched` frame
    // authority beside the one-shot op plus the Controlled sticky state
    // target. A fresh true sticky fact with a correlated successful
    // native-state receipt (no frame attempt yet) must keep the same
    // frame/op available on the next reply.
    assert_eq!(
        row.frame_authority,
        ScopeAuthority::Untouched,
        "sticky placement rides the op, not frame authority: {row:?}"
    );
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(3, vec![sticky_fact("win-a", "out-a", 0, Some(true))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        true,
        rev,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
    )];
    let after = accepted(&mut engine, &proof);
    let held = desire(&after, "win-a");
    assert!(held.floating, "still sticky float: {held:?}");
    assert_eq!(
        held.effective_frame,
        Some(expected),
        "same centered frame after state receipt: {held:?}"
    );
    assert_eq!(
        held.frame_operation.as_deref(),
        Some("op-1"),
        "same op still available after state receipt: {held:?}"
    );
    assert_eq!(
        engine.world.settlement.retained_floats.len(),
        1,
        "no frame attempt yet: placement still outstanding"
    );
}

#[test]
fn native_sticky_on_from_tile_reuses_retained_float_placement() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    // Distinct user placement (not the centered fallback, not the tile
    // frame): reusing it proves the durable retained read.
    let user = Rect {
        x: 300,
        y: 200,
        w: 250,
        h: 180,
    };
    let fallback = Rect {
        x: 165,
        y: 117,
        w: 470,
        h: 326,
    };
    assert_ne!(user, fallback);
    let placed = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            toggle_float_rect("win-a", user),
        ),
    );
    assert_eq!(
        desire(&placed, "win-a").effective_frame,
        Some(user),
        "float publishes the user placement"
    );
    let unplaced = accepted(
        &mut engine,
        &cmd(3, 2, vec![fact("win-a", "out-a", 0)], toggle_float("win-a")),
    );
    assert!(!desire(&unplaced, "win-a").floating, "unfloat retiles");
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            4,
            3,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let (value, authority, seq) = target_row(&reply, "win-a").expect("sticky target");
    assert_eq!((value, seq), (true, Some(3)));
    assert_eq!(authority, ScopeAuthority::Controlled);
    let row = desire(&reply, "win-a");
    assert!(row.floating, "sticky floats: {row:?}");
    assert_eq!(
        row.effective_frame,
        Some(user),
        "sticky reuses the retained user placement, not the fallback: {row:?}"
    );
    assert_eq!(
        row.frame_operation.as_deref(),
        Some("op-3"),
        "one-shot placement token: {row:?}"
    );
}

#[test]
fn native_sticky_on_from_float_preserves_observed_frame() {
    let mut engine = native_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![float_fact("win-a", "out-a", 0, 0)]),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            2,
            1,
            vec![float_fact("win-a", "out-a", 0, 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let row = desire(&reply, "win-a");
    assert!(row.floating, "sticky floats: {row:?}");
    // Float-origin preserves the observed frame by issuing no placement:
    // never the centered fallback, never a one-shot token.
    assert_eq!(
        row.frame_operation, None,
        "no placement token for float-origin: {row:?}"
    );
    assert!(
        row.effective_frame.is_none()
            || row.effective_frame
                == Some(Rect {
                    x: 0,
                    y: 0,
                    w: 200,
                    h: 200,
                }),
        "float-origin preserves frame: {row:?}"
    );
}

#[test]
fn native_on_from_float_records_true_prior() {
    let mut engine = native_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![float_fact("win-a", "out-a", 0, 0)]),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            2,
            1,
            vec![float_fact("win-a", "out-a", 0, 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let save = reply.intent_desired.first().expect("one save");
    assert_eq!(
        (*save.data.as_ref().expect("bytes")),
        IntentData::new(Some(true), Some(true))
    );
    assert_eq!(binding_value(&engine, "win-a"), Some(true));
}

#[test]
fn native_off_holds_float_runtime_and_queues_off_record() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let before_home = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member")
        .home
        .clone();
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let after = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(after.home, before_home);
    assert!(after.floating);
    let save = reply.intent_desired.first().expect("one save");
    assert_eq!(
        (*save.data.as_ref().expect("bytes")),
        IntentData::new(Some(false), None)
    );
    let (value, _, seq) = target_row(&reply, "win-a").expect("sticky target");
    assert_eq!((value, seq), (false, Some(2)));
}

#[test]
fn native_toggle_float_holds_runtime_with_tile_base() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let before_home = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member")
        .home
        .clone();
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(3, 2, vec![fact("win-a", "out-a", 0)], toggle_float("win-a")),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let after = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(after.home, before_home);
    assert!(after.floating);
    let save = reply.intent_desired.first().expect("one save");
    assert_eq!(
        (*save.data.as_ref().expect("bytes")),
        IntentData::new(Some(false), None)
    );
    let (value, _, _) = target_row(&reply, "win-a").expect("sticky target");
    assert!(!value);
}

#[test]
fn native_off_prior_float_dest_floating_still_publishes_clear() {
    let mut engine = native_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![float_fact("win-a", "out-a", 0, 0)]),
    );
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![float_fact("win-a", "out-a", 0, 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![float_fact("win-a", "out-a", 0, 0)],
            WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
                tiled: false,
            },
        ),
    );
    assert!(!engine.world.floating_scopes.is_empty());
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            4,
            3,
            vec![float_fact("win-a", "out-a", 0, 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let (value, _, _) = target_row(&reply, "win-a").expect("sticky clear publishes");
    assert!(!value);
}

#[test]
fn native_unknown_sticky_rejects_state_unknown() {
    let mut engine = native_engine();
    let mut unknown = fact("win-a", "out-a", 0);
    unknown.sticky = None;
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(2, 1, vec![unknown], set_sticky("win-a", true)),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(Some(
            crate::world_report::CommandResult::Rejected {
                kind: CommandRejectKind::StateUnknown
            }
        ))
    );
    assert!(engine.world.settlement.retained_states.is_empty());
    assert!(
        engine.world.intent.intent_desired.is_empty(),
        "unknown refusal stores nothing"
    );
}

#[test]
fn native_unknown_raw_null_masks_semantic_restore() {
    // Restored semantic sticky must not mask an unreadable raw null:
    // command decisions stay typed StateUnknown on the native route.
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&false)
    );
    let mut unknown = fact("win-a", "out-a", 0);
    unknown.sticky = None;
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(3, 2, vec![unknown], set_sticky("win-a", false)),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(Some(
            crate::world_report::CommandResult::Rejected {
                kind: CommandRejectKind::StateUnknown
            }
        ))
    );
}

#[test]
fn native_same_state_noop_keeps_target_and_reauthorizes_after_ambiguous() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let first = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let (value, _, seq) = target_row(&first, "win-a").expect("target");
    assert_eq!((value, seq), (true, Some(1)));
    let (second, second_settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(second_settlements.len(), 1);
    assert!(matches!(
        second_settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let (_, _, second_seq) = target_row(&second, "win-a").expect("target retained");
    assert_eq!(second_seq, Some(1));
    let key = (WindowId("win-a".to_owned()), StateProperty::Sticky);
    let mut binding = engine
        .world
        .settlement
        .retained_states
        .get(&key)
        .expect("binding")
        .clone();
    binding.spent = true;
    binding.disposition = AttemptOutcome::PossiblyExecuted;
    engine
        .world
        .settlement
        .retained_states
        .insert(key.clone(), binding);
    let (third, third_settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            4,
            3,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(third_settlements.len(), 1);
    assert!(matches!(
        third_settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let (_, _, third_seq) = target_row(&third, "win-a").expect("reauthorized");
    assert_eq!(third_seq, Some(3));
}

#[test]
fn native_target_cmdseq_and_revision_stable_across_observation() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let first = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let first_rev = first.state_revision;
    let (_, _, first_seq) = target_row(&first, "win-a").expect("target");
    let (second, second_settlements) =
        accepted_with_settlements(&mut engine, &observe(3, vec![fact("win-a", "out-a", 0)]));
    assert!(second_settlements.is_empty());
    let (_, _, second_seq) = target_row(&second, "win-a").expect("retained target");
    assert_eq!(first_seq, second_seq);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding retained");
    assert_eq!(binding.target.revision, first_rev);
}

#[test]
fn native_spent_binding_never_controlled() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let key = (WindowId("win-a".to_owned()), StateProperty::Sticky);
    let mut binding = engine
        .world
        .settlement
        .retained_states
        .get(&key)
        .expect("binding")
        .clone();
    binding.spent = true;
    binding.disposition = AttemptOutcome::PossiblyExecuted;
    engine.world.settlement.retained_states.insert(key, binding);
    let reply = accepted(&mut engine, &observe(3, vec![fact("win-a", "out-a", 0)]));
    let (_, authority, seq) = target_row(&reply, "win-a").expect("target retained");
    assert_eq!(seq, Some(1));
    assert_ne!(authority, ScopeAuthority::Controlled);
}

#[test]
fn native_spent_retry_reemits_canonical_save_preserving_prior() {
    use crate::world_report::{FrameSetter, StateAttempt};
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let first = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let first_save = first.intent_desired.first().expect("one save").data.clone();
    assert_eq!(
        *first_save.as_ref().expect("bytes"),
        IntentData::new(Some(true), Some(false))
    );
    // Drive the binding to spent/PossiblyExecuted through the real
    // settlement producer: a threw attempt with the exact target revision.
    let key = (WindowId("win-a".to_owned()), StateProperty::Sticky);
    let revision = engine
        .world
        .settlement
        .retained_states
        .get(&key)
        .expect("binding")
        .target
        .revision;
    let mut settled = observe(3, vec![fact("win-a", "out-a", 0)]);
    settled.state_attempts = vec![StateAttempt {
        window: WindowId("win-a".to_owned()),
        property: StateProperty::Sticky,
        target: true,
        revision,
        disposition: FrameSetter::Threw,
        pre: None,
        post: None,
        attempt_ms: 7,
    }];
    accepted(&mut engine, &settled);
    let spent = engine
        .world
        .settlement
        .retained_states
        .get(&key)
        .expect("binding");
    assert!(spent.spent, "producer marks spent");
    assert_eq!(spent.disposition, AttemptOutcome::PossiblyExecuted);
    // Fresh retry with a new sequence reauthorizes: new binding owned by
    // the new command, canonical save preserving the original prior
    // (not the now-float runtime).
    let (retry, retry_settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            4,
            3,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(retry_settlements.len(), 1);
    assert!(matches!(
        retry_settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let save = retry
        .intent_desired
        .first()
        .expect("retry save")
        .data
        .clone();
    assert_eq!(save, first_save, "retry preserves original prior");
    assert_eq!(
        *save.as_ref().expect("bytes"),
        IntentData::new(Some(true), Some(false))
    );
    let (_, _, seq) = target_row(&retry, "win-a").expect("reauthorized");
    assert_eq!(seq, Some(3));
    let rebound = engine
        .world
        .settlement
        .retained_states
        .get(&key)
        .expect("binding");
    assert!(!rebound.spent, "replacement binding is fresh");
    assert_eq!(rebound.disposition, AttemptOutcome::Unattempted);
    let meta = rebound.sticky_meta().expect("meta");
    assert_eq!(meta.command_seq, Some(3));
    assert_eq!(meta.prior_restored_sticky, Some(false));
    assert_eq!(
        meta.requested_save,
        Some(IntentData::new(Some(true), Some(false)))
    );
}

use crate::world_report::{FrameSetter, StateAttempt};

fn sticky_attempt(
    window: &str,
    target: bool,
    revision: u64,
    setter: FrameSetter,
    pre: Option<bool>,
    post: Option<bool>,
) -> StateAttempt {
    StateAttempt {
        window: WindowId(window.to_owned()),
        property: StateProperty::Sticky,
        target,
        revision,
        disposition: setter,
        pre,
        post,
        attempt_ms: 7,
    }
}

fn sticky_fact(
    window: &str,
    output: &str,
    x: i32,
    sticky: Option<bool>,
) -> crate::world_report::WindowFact {
    let mut row = fact(window, output, x);
    row.sticky = sticky;
    row
}

fn binding_rev(engine: &WorldEngine, window: &str) -> u64 {
    engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId(window.to_owned()), StateProperty::Sticky))
        .expect("binding")
        .target
        .revision
}

#[test]
fn native_on_applied_marks_done_no_extra_save() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let on_reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(on_reply.intent_desired.len(), 1);
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(3, vec![sticky_fact("win-a", "out-a", 0, Some(true))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        true,
        rev,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
    )];
    let reply = accepted(&mut engine, &proof);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    assert!(binding.spent);
    let meta = binding.sticky_meta().expect("meta");
    assert!(meta.followup_done, "on applied marks done");
    assert_eq!(meta.command_seq, Some(1));
    assert_eq!(reply.intent_desired.len(), 1, "no extra save on applied");
    assert_eq!(
        reply.intent_desired[0].data,
        Some(IntentData::new(Some(true), Some(false)))
    );
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&false)
    );
}

#[test]
fn native_off_unmatched_keeps_float_no_premature_tile() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    // Raw clears to false but the attempt revision mismatches: never unlocks.
    let mut unmatched = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    unmatched.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev + 100,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &unmatched);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_ne!(binding.disposition, AttemptOutcome::Applied);
    assert!(!binding.sticky_meta().expect("meta").followup_done);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "holds sticky-float, no premature tile");
}

#[test]
fn native_off_matched_applied_lands_dest_tile() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let off_reply = accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(off_reply.intent_desired.len(), 1);
    let rev = binding_rev(&engine, "win-a");
    let dest = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding")
        .sticky_meta()
        .expect("meta")
        .dest
        .clone();
    let mut proof = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let reply = accepted(&mut engine, &proof);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    assert!(binding.sticky_meta().expect("meta").followup_done);
    assert_eq!(reply.intent_desired.len(), 1, "no extra save on followup");
    assert_eq!(
        reply.intent_desired[0].data,
        Some(IntentData::new(Some(false), None))
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(member.home, dest);
    assert!(!member.floating, "prior false lands tile");
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
}

#[test]
fn toggle_after_external_unpin_settles_on_already_satisfied_receipt() {
    // Pin settles, GNOME native move-to-workspace unsticks
    // (the fact reads false while core retains pin intent), then
    // ToggleSticky mints the off target. A genuine setter call
    // receipt with pre == post == target == false must settle
    // Applied and run the off followup. Without a receipt, the
    // off target cannot settle.
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let on_rev = binding_rev(&engine, "win-a");
    let mut on_proof = observe(3, vec![sticky_fact("win-a", "out-a", 0, Some(true))]);
    on_proof.state_attempts = vec![sticky_attempt(
        "win-a",
        true,
        on_rev,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
    )];
    accepted(&mut engine, &on_proof);
    // External unpin clears the native fact but not core's pin intent.
    accepted(
        &mut engine,
        &observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]),
    );
    assert!(
        engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    let toggle = WorldCommand::ToggleSticky {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
    };
    let off_reply = accepted(
        &mut engine,
        &cmd(
            5,
            2,
            vec![sticky_fact("win-a", "out-a", 0, Some(false))],
            toggle,
        ),
    );
    let (value, authority, seq) = target_row(&off_reply, "win-a").expect("off target");
    assert_eq!((value, seq), (false, Some(2)));
    assert_eq!(authority, ScopeAuthority::Controlled);
    let off_rev = binding_rev(&engine, "win-a");
    let mut off_proof = observe(6, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    off_proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        off_rev,
        FrameSetter::Accepted,
        Some(false),
        Some(false),
    )];
    accepted(&mut engine, &off_proof);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    assert!(binding.sticky_meta().expect("meta").followup_done);
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
}

#[test]
fn native_off_prior_true_applied_lands_float() {
    let mut engine = native_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![float_fact("win-a", "out-a", 0, 0)]),
    );
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![float_fact("win-a", "out-a", 0, 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![float_fact("win-a", "out-a", 0, 0)],
            set_sticky("win-a", false),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "prior true honors float");
    assert!(
        engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
}

#[test]
fn native_off_adopted_holds_then_applied_lands_float() {
    let mut engine = native_engine();
    let mut adopted = fact("win-a", "out-a", 0);
    adopted.sticky = Some(true);
    accepted(&mut engine, &bootstrap(vec![adopted.clone()]));
    let off_reply = accepted(
        &mut engine,
        &cmd(2, 1, vec![adopted.clone()], set_sticky("win-a", false)),
    );
    assert_eq!(off_reply.intent_desired.len(), 1);
    assert!(
        engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned())),
        "adopted provenance retained while awaiting proof"
    );
    let rev = binding_rev(&engine, "win-a");
    // Raw clears early with an unmatched revision: must not tile prematurely.
    let mut early = observe(3, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    early.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev + 50,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &early);
    let held = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(
        engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned())),
        "semantic hold survives early raw clear"
    );
    let _ = held;
    // Matched proof lands the requested float.
    let mut proof = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.windows[0].transient = Some(true);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "adopted off lands normal float");
}

#[test]
fn native_toggle_float_adopted_applied_tiles() {
    let mut engine = native_engine();
    let mut adopted = fact("win-a", "out-a", 0);
    adopted.sticky = Some(true);
    accepted(&mut engine, &bootstrap(vec![adopted.clone()]));
    accepted(
        &mut engine,
        &cmd(2, 1, vec![adopted.clone()], toggle_float("win-a")),
    );
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(3, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(
        !member.floating,
        "toggle-float clear always lands tile base"
    );
}

#[test]
fn native_off_floating_dest_lands_floated_with_tile_base() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
                tiled: false,
            },
        ),
    );
    let off_reply = accepted(
        &mut engine,
        &cmd(
            4,
            3,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(off_reply.intent_desired.len(), 1);
    let rev = binding_rev(&engine, "win-a");
    let dest = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding")
        .sticky_meta()
        .expect("meta")
        .dest
        .clone();
    let mut proof = observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(member.home, dest);
    assert!(
        !engine.world.layout.contains_domain(&dest),
        "floating dest forces no session"
    );
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned())),
        "tile base carries no explicit-float mark"
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.clone()),
        Some(IntentData::new(Some(false), None)),
        "tile base saved"
    );
}

#[test]
fn native_off_cross_workspace_prior_false_lands_dest_tile() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            WorldCommand::SelectTrailing { output: None },
        ),
    );
    let dest_view = engine
        .tx(|tx| tx.effective_view(&OutputId("out-a".to_owned())))
        .expect("trailing view");
    let (_off_reply, off_settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            4,
            3,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(off_settlements.len(), 1);
    assert!(matches!(
        off_settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let meta = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding")
        .sticky_meta()
        .expect("meta")
        .clone();
    assert_ne!(meta.home, meta.dest, "cross-workspace setup");
    assert_eq!(meta.dest.workspace.0, dest_view);
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(member.home, meta.dest, "lands at frozen command dest");
    assert!(!member.floating, "prior false cross lands tile");
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert!(binding.sticky_meta().expect("meta").followup_done);
}

#[test]
fn native_off_cross_workspace_prior_true_lands_dest_float() {
    let mut engine = native_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![float_fact("win-a", "out-a", 0, 0)]),
    );
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![float_fact("win-a", "out-a", 0, 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![float_fact("win-a", "out-a", 0, 0)],
            WorldCommand::SelectTrailing { output: None },
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            4,
            3,
            vec![float_fact("win-a", "out-a", 0, 0)],
            set_sticky("win-a", false),
        ),
    );
    let meta = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding")
        .sticky_meta()
        .expect("meta")
        .clone();
    assert_ne!(meta.home, meta.dest, "cross-workspace setup");
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.windows[0].transient = Some(true);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(member.home, meta.dest);
    assert!(member.floating, "prior true cross lands float");
}

#[test]
fn native_off_held_and_minimized_retain_proof_then_recover_once() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    // Incomplete inventory attempt: spent latches, disposition ambiguous.
    let mut incomplete = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    incomplete.inventory_complete = false;
    incomplete.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &incomplete);
    let mid = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_ne!(mid.disposition, AttemptOutcome::Applied);
    assert!(!mid.sticky_meta().expect("meta").followup_done);
    // Minimized attempt on the same spent binding never unlocks the tile.
    let mut minimized_fact = sticky_fact("win-a", "out-a", 0, Some(false));
    minimized_fact.minimized = Some(true);
    let mut minimized = observe(5, vec![minimized_fact]);
    minimized.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Threw,
        None,
        None,
    )];
    accepted(&mut engine, &minimized);
    let still = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(still.floating, "no premature tile while unreadable");
    // Healthy record-free recovery settles exactly once.
    let recovered = accepted(
        &mut engine,
        &observe(6, vec![sticky_fact("win-a", "out-a", 0, Some(false))]),
    );
    assert_eq!(recovered.intent_desired.len(), 1, "recovery retains");
    let done = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_eq!(done.disposition, AttemptOutcome::Applied);
    assert!(done.sticky_meta().expect("meta").followup_done);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(!member.floating, "healthy recovery lands tile once");
}

#[test]
fn native_off_duplicate_attempt_no_repeat() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let first_home = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member")
        .home
        .clone();
    let mut duplicate = observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    duplicate.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let reply = accepted(&mut engine, &duplicate);
    assert_eq!(reply.intent_desired.len(), 1);
    assert_eq!(
        reply.intent_desired[0].data,
        Some(IntentData::new(Some(false), None))
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert!(binding.sticky_meta().expect("meta").followup_done);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(member.home, first_home);
    assert!(!member.floating);
}

fn refused_proof(
    seq: u64,
    windows: Vec<crate::world_report::WindowFact>,
    window: &str,
    target: bool,
    rev: u64,
    pre_post: bool,
) -> WorldReportV4 {
    let mut proof = observe(seq, windows);
    proof.state_attempts = vec![sticky_attempt(
        window,
        target,
        rev,
        FrameSetter::Refused,
        Some(pre_post),
        Some(pre_post),
    )];
    proof
}

fn rollback_binding(
    engine: &WorldEngine,
    window: &str,
) -> crate::world_state::RetainedStateBinding {
    engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId(window.to_owned()), StateProperty::Sticky))
        .expect("binding")
        .clone()
}

#[test]
fn native_on_refused_proven_null_clears_and_returns_tile() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let home_before = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member")
        .home
        .clone();
    let on_reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(on_reply.intent_desired.len(), 1);
    assert!(
        engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned())),
        "producer holds sticky-float runtime"
    );
    let rev = binding_rev(&engine, "win-a");
    let reply = accepted(
        &mut engine,
        &refused_proof(
            3,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            true,
            rev,
            false,
        ),
    );
    assert_eq!(
        reply.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: None,
        }],
        "no prior means null-clear rollback"
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned())),
        Some(&None),
        "prior absence restores explicit clear"
    );
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned())),
        "sticky provenance rolled back"
    );
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(member.home, home_before);
    assert!(!member.floating, "on refusal returns original tile");
    assert_eq!(
        engine
            .world
            .staged
            .facts
            .get(&WindowId("win-a".to_owned()))
            .and_then(|fact| fact.sticky),
        Some(false),
        "raw facts are never rewritten"
    );
    let binding = rollback_binding(&engine, "win-a");
    assert!(binding.spent);
    assert_eq!(binding.disposition, AttemptOutcome::RefusedProven);
    assert!(binding.sticky_meta().expect("meta").followup_done);
    let (_, authority, seq) = target_row(&reply, "win-a").expect("target retained");
    assert_eq!(seq, Some(1));
    assert_ne!(authority, ScopeAuthority::Controlled);
    // A duplicate of the original proof retains the same target.
    let again = accepted(
        &mut engine,
        &refused_proof(
            4,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            true,
            rev,
            false,
        ),
    );
    assert_eq!(
        again.intent_desired, reply.intent_desired,
        "duplicate retains"
    );
}

#[test]
fn native_off_refused_proven_restores_prior_and_keeps_sticky() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let prior = IntentData::new(Some(true), Some(false));
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&prior)
    );
    let off_reply = accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(off_reply.intent_desired.len(), 1);
    let rev = binding_rev(&engine, "win-a");
    let home = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member")
        .home
        .clone();
    let reply = accepted(
        &mut engine,
        &refused_proof(
            4,
            vec![sticky_fact("win-a", "out-a", 0, Some(true))],
            "win-a",
            false,
            rev,
            true,
        ),
    );
    assert_eq!(
        reply.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: Some(prior.clone()),
        }],
        "rollback restores the exact prior record"
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&prior)
    );
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&false),
        "off refusal keeps prior sticky"
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(member.home, home);
    assert!(member.floating, "sticky runtime preserved");
    let binding = rollback_binding(&engine, "win-a");
    assert_eq!(binding.disposition, AttemptOutcome::RefusedProven);
    assert!(binding.sticky_meta().expect("meta").followup_done);
    let (_, authority, _) = target_row(&reply, "win-a").expect("target retained");
    assert_ne!(authority, ScopeAuthority::Controlled);
}

#[test]
fn native_refused_restores_all_nine_prior_shapes() {
    let priors = [
        IntentData::new(None, None),
        IntentData::new(None, Some(false)),
        IntentData::new(None, Some(true)),
        IntentData::new(Some(false), None),
        IntentData::new(Some(false), Some(false)),
        IntentData::new(Some(false), Some(true)),
        IntentData::new(Some(true), None),
        IntentData::new(Some(true), Some(false)),
        IntentData::new(Some(true), Some(true)),
    ];
    for prior in priors {
        let mut engine = native_engine();
        // Establish the prior through the real import producer: a single
        // sticky-bearing, float-only, or null/null row on a healthy fact.
        // Sticky-bearing and float-true priors need a healthy float
        // exception for admission; tile and null priors admit on tile.
        let float_healthy = prior.sticky_prior.is_some() || prior.float == Some(true);
        let mut base = if float_healthy {
            bootstrap(vec![float_fact("win-a", "out-a", 0, 0)])
        } else {
            bootstrap(vec![fact("win-a", "out-a", 0)])
        };
        base.intent_records = vec![IntentRecord {
            win: WindowId("win-a".to_owned()),
            data: encode_intent_data(&prior),
        }];
        accepted(&mut engine, &base);
        assert_eq!(
            engine
                .world
                .intent
                .intent_desired
                .get(&WindowId("win-a".to_owned()))
                .and_then(|e| e.as_ref()),
            Some(&prior),
            "import establishes exact prior {prior:?}"
        );
        let sticky_now = prior.sticky_prior.is_some();
        if let Some(expected) = prior.sticky_prior {
            assert_eq!(
                engine
                    .world
                    .intent
                    .restored_sticky
                    .get(&WindowId("win-a".to_owned())),
                Some(&expected),
                "sticky-bearing import admits exact prior {prior:?}"
            );
        }
        // Sticky subjects refuse OFF (proof keeps raw true); the rest
        // refuse ON (proof keeps raw false).
        let command = set_sticky("win-a", !sticky_now);
        let fact_row = if sticky_now {
            sticky_fact("win-a", "out-a", 0, Some(true))
        } else if float_healthy {
            let mut row = float_fact("win-a", "out-a", 0, 0);
            row.sticky = Some(false);
            row
        } else {
            fact("win-a", "out-a", 0)
        };
        accepted(&mut engine, &cmd(2, 1, vec![fact_row.clone()], command));
        let home = rollback_binding(&engine, "win-a")
            .sticky_meta()
            .expect("meta")
            .home
            .clone();
        let rev = binding_rev(&engine, "win-a");
        let raw = if sticky_now { Some(true) } else { Some(false) };
        let mut row = fact_row.clone();
        row.sticky = raw;
        let reply = accepted(
            &mut engine,
            &refused_proof(3, vec![row], "win-a", !sticky_now, rev, sticky_now),
        );
        assert_eq!(
            reply.intent_desired,
            vec![IntentDesire {
                win: WindowId("win-a".to_owned()),
                data: Some(prior.clone()),
            }],
            "rollback restores exact prior {prior:?}"
        );
        assert_eq!(
            engine
                .world
                .intent
                .intent_desired
                .get(&WindowId("win-a".to_owned()))
                .and_then(|e| e.as_ref()),
            Some(&prior),
            "saved knowledge restored on commit {prior:?}"
        );
        let member = engine
            .world
            .workspace
            .members
            .get(&WindowId("win-a".to_owned()))
            .expect("member");
        assert_eq!(member.home, home, "home restored {prior:?}");
        if sticky_now {
            assert!(
                engine
                    .world
                    .intent
                    .restored_sticky
                    .contains_key(&WindowId("win-a".to_owned())),
                "off refusal keeps prior sticky {prior:?}"
            );
            assert!(member.floating, "sticky runtime {prior:?}");
        } else if prior.float == Some(true) {
            assert!(member.floating, "original float returns {prior:?}");
            assert!(
                engine
                    .world
                    .intent
                    .restored_floats
                    .contains(&WindowId("win-a".to_owned())),
                "float provenance restored {prior:?}"
            );
        } else {
            assert!(!member.floating, "original tile returns {prior:?}");
        }
        let binding = rollback_binding(&engine, "win-a");
        assert_eq!(
            binding.disposition,
            AttemptOutcome::RefusedProven,
            "{prior:?}"
        );
        assert!(binding.sticky_meta().expect("meta").followup_done);
    }
}

#[test]
fn native_on_refused_restores_prior_ordinary_toggle_float_save() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    // An ordinary ToggleFloat stages the tile-base... float save first.
    let floated = accepted(
        &mut engine,
        &cmd(2, 1, vec![fact("win-a", "out-a", 0)], toggle_float("win-a")),
    );
    assert_eq!(floated.intent_desired.len(), 1);
    let prior = IntentData::new(Some(true), None);
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&prior)
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![float_fact("win-a", "out-a", 0, 0)],
            set_sticky("win-a", true),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    let mut raw = float_fact("win-a", "out-a", 0, 0);
    raw.sticky = Some(false);
    let reply = accepted(
        &mut engine,
        &refused_proof(4, vec![raw], "win-a", true, rev, false),
    );
    assert_eq!(
        reply.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: Some(prior.clone()),
        }]
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&prior)
    );
    assert!(
        engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "original float returns");
}

#[test]
fn native_ambiguous_keeps_requested_without_retry() {
    // Threw proof stays ambiguous: requested record kept, no save, no
    // followup, runtime still holds the sticky float.
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let requested = IntentData::new(Some(false), None);
    let rev = binding_rev(&engine, "win-a");
    let mut threw = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(true))]);
    threw.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Threw,
        Some(true),
        Some(true),
    )];
    let reply = accepted(&mut engine, &threw);
    assert_eq!(reply.intent_desired.len(), 1, "ambiguous mints no save");
    assert_eq!(
        reply.intent_desired[0].data,
        Some(IntentData::new(Some(false), None))
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&requested),
        "requested record retained"
    );
    let binding = rollback_binding(&engine, "win-a");
    assert_eq!(binding.disposition, AttemptOutcome::PossiblyExecuted);
    assert!(!binding.sticky_meta().expect("meta").followup_done);
    assert!(
        engine
            .world
            .workspace
            .members
            .get(&WindowId("win-a".to_owned()))
            .expect("member")
            .floating,
        "no premature tile on ambiguity"
    );
    let (_, authority, _) = target_row(&reply, "win-a").expect("target retained");
    assert_ne!(authority, ScopeAuthority::Controlled);
    // A mismatched revision never unlocks the binding either.
    let mut mismatch = observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(true))]);
    mismatch.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev + 100,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let reply = accepted(&mut engine, &mismatch);
    assert_eq!(reply.intent_desired.len(), 1, "mismatch projects requested");
    assert_eq!(
        reply.intent_desired[0].data,
        Some(IntentData::new(Some(false), None))
    );
    let binding = rollback_binding(&engine, "win-a");
    assert!(binding.spent, "earlier capture latches spent");
    assert_eq!(
        binding.disposition,
        AttemptOutcome::PossiblyExecuted,
        "wrong revision never resolves"
    );
    assert_eq!(
        binding
            .pending
            .as_ref()
            .and_then(crate::world_attempts::PropertyAttempt::as_state)
            .map(|evidence| evidence.disposition),
        Some(crate::world_attempts::AttemptDisposition::Threw),
        "wrong revision never replaces retained proof"
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&requested)
    );
    // An unreadable (incomplete-inventory) exact refusal also stays
    // ambiguous with the requested record intact.
    let mut gapped = observe(6, vec![sticky_fact("win-a", "out-a", 0, Some(true))]);
    gapped.inventory_complete = false;
    gapped.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Refused,
        Some(true),
        Some(true),
    )];
    let reply = accepted(&mut engine, &gapped);
    assert_eq!(reply.intent_desired.len(), 1, "gapped projects requested");
    assert_eq!(
        reply.intent_desired[0].data,
        Some(IntentData::new(Some(false), None))
    );
    assert_eq!(
        rollback_binding(&engine, "win-a").disposition,
        AttemptOutcome::PossiblyExecuted
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&requested)
    );
}

#[test]
fn native_refused_overlay_held_then_healthy_recovery_emits_once() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    // A fullscreen overlay still proves refusal (exact tuple against the
    // readable sticky fact) but the followup holds: no write, proof kept.
    let mut overlay = sticky_fact("win-a", "out-a", 0, Some(true));
    overlay.fullscreen = Some(true);
    let held = accepted(
        &mut engine,
        &refused_proof(4, vec![overlay], "win-a", false, rev, true),
    );
    assert_eq!(
        rollback_binding(&engine, "win-a").disposition,
        AttemptOutcome::RefusedProven
    );
    assert_eq!(held.intent_desired.len(), 1, "held retains");
    assert!(
        !rollback_binding(&engine, "win-a")
            .sticky_meta()
            .expect("meta")
            .followup_done
    );
    // Healthy record-free recovery rolls back exactly once.
    let recovered = accepted(
        &mut engine,
        &observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(true))]),
    );
    let prior = IntentData::new(Some(true), Some(false));
    assert_eq!(
        recovered.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: Some(prior),
        }]
    );
    assert!(
        rollback_binding(&engine, "win-a")
            .sticky_meta()
            .expect("meta")
            .followup_done
    );
    let again = accepted(
        &mut engine,
        &observe(6, vec![sticky_fact("win-a", "out-a", 0, Some(true))]),
    );
    assert_eq!(
        again.intent_desired, recovered.intent_desired,
        "recovery retains"
    );
}

#[test]
fn native_rollback_same_window_replacement_owns_new_intent() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let first_rev = binding_rev(&engine, "win-a");
    // A newer same-window command replaces the binding (new meta, new
    // revision); the stale proof for the old revision never acts.
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let second_rev = binding_rev(&engine, "win-a");
    assert_ne!(first_rev, second_rev);
    let stale = accepted(
        &mut engine,
        &refused_proof(
            4,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            true,
            first_rev,
            false,
        ),
    );
    assert_eq!(
        stale.intent_desired.len(),
        1,
        "old proof cannot act on new intent"
    );
    assert_eq!(
        stale.intent_desired[0].data,
        Some(IntentData::new(Some(false), None))
    );
    assert_eq!(binding_rev(&engine, "win-a"), second_rev);
    assert!(
        !rollback_binding(&engine, "win-a")
            .sticky_meta()
            .expect("meta")
            .followup_done
    );
    // The current proof rolls back the current intent only.
    let reply = accepted(
        &mut engine,
        &refused_proof(
            5,
            vec![sticky_fact("win-a", "out-a", 0, Some(true))],
            "win-a",
            false,
            second_rev,
            true,
        ),
    );
    let prior = IntentData::new(Some(true), Some(false));
    assert_eq!(
        reply.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: Some(prior),
        }]
    );
}

#[test]
fn native_rollback_unrelated_newer_command_preserved() {
    let mut engine = native_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)]),
    );
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
            set_sticky("win-a", false),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    // A newer command on an unrelated window shares the proof report; the
    // rollback still drains alongside the fresh save.
    let mut proof = refused_proof(
        4,
        vec![
            sticky_fact("win-a", "out-a", 0, Some(true)),
            fact("win-b", "out-a", 400),
        ],
        "win-a",
        false,
        rev,
        true,
    );
    proof.command_seq = Some(3);
    proof.command = Some(set_sticky("win-b", true));
    let reply = accepted(&mut engine, &proof);
    let prior = IntentData::new(Some(true), Some(false));
    let rollback = IntentDesire {
        win: WindowId("win-a".to_owned()),
        data: Some(prior),
    };
    let fresh = reply
        .intent_desired
        .iter()
        .find(|write| write.win == WindowId("win-b".to_owned()))
        .expect("fresh unrelated save emits");
    assert_eq!(
        fresh.data.as_ref().cloned(),
        Some(IntentData::new(Some(true), Some(false)))
    );
    assert!(
        reply.intent_desired.contains(&rollback),
        "unrelated command never erases rollback: {:?}",
        reply.intent_desired
    );
}

#[test]
fn native_rollback_consumed_report_still_emits() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    // A consumed (redelivered) command envelope carrying fresh refusal
    // proof still rolls back: consumption suppresses command saves only.
    let mut proof = refused_proof(
        4,
        vec![sticky_fact("win-a", "out-a", 0, Some(true))],
        "win-a",
        false,
        rev,
        true,
    );
    proof.command_seq = Some(2);
    proof.command = Some(set_sticky("win-a", false));
    match engine.handle_report(&proof, &[]).0 {
        WorldOutcome::CommandConsumed(reply) => {
            let prior = IntentData::new(Some(true), Some(false));
            assert_eq!(
                reply.intent_desired,
                vec![IntentDesire {
                    win: WindowId("win-a".to_owned()),
                    data: Some(prior),
                }],
                "consumed suppresses command saves, not rollback"
            );
        }
        other => panic!("expected consumed, got {other:?}"),
    }
    assert!(
        rollback_binding(&engine, "win-a")
            .sticky_meta()
            .expect("meta")
            .followup_done
    );
}

#[test]
fn native_toggle_float_refused_keeps_sticky_tile_base() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(3, 2, vec![fact("win-a", "out-a", 0)], toggle_float("win-a")),
    );
    let rev = binding_rev(&engine, "win-a");
    let reply = accepted(
        &mut engine,
        &refused_proof(
            4,
            vec![sticky_fact("win-a", "out-a", 0, Some(true))],
            "win-a",
            false,
            rev,
            true,
        ),
    );
    // A toggle-float clear refuses like OFF: prior sticky kept, and the
    // rollback restores the on-command record (tile base requested).
    let prior = IntentData::new(Some(true), Some(false));
    assert_eq!(
        reply.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: Some(prior),
        }]
    );
    assert!(
        engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        engine
            .world
            .workspace
            .members
            .get(&WindowId("win-a".to_owned()))
            .expect("member")
            .floating
    );
}

#[test]
fn native_off_cross_workspace_refused_rolls_back_home() {
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            WorldCommand::SelectTrailing { output: None },
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            4,
            3,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let binding = rollback_binding(&engine, "win-a");
    let meta = binding.sticky_meta().expect("meta");
    assert_ne!(meta.home, meta.dest, "cross-workspace setup");
    let rev = binding_rev(&engine, "win-a");
    let reply = accepted(
        &mut engine,
        &refused_proof(
            5,
            vec![sticky_fact("win-a", "out-a", 0, Some(true))],
            "win-a",
            false,
            rev,
            true,
        ),
    );
    let prior = IntentData::new(Some(true), Some(false));
    assert_eq!(
        reply.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: Some(prior),
        }]
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(member.home, meta.home, "lands at frozen home on refusal");
    assert!(member.floating, "prior sticky keeps float");
    assert!(
        rollback_binding(&engine, "win-a")
            .sticky_meta()
            .expect("meta")
            .followup_done
    );
}

#[test]
fn native_rollback_reserve_rejects_before_mutation_and_small_retry_rolls_back() {
    use crate::world_engine::{
        AdmissionGateDecision, CoreAdmissionGate, ExactInnerCheck, ExactInnerDecision,
        FutureReserveGateFacts, KIND_REPLY_SIZE, PreflightGateFacts,
    };
    use std::cell::{Cell, RefCell};

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct ObservedPreflight {
        effective_command: Option<WorldCommand>,
        intent_desired_count: usize,
        home_intent_count: usize,
        domain_count: usize,
        screen_count: usize,
        staged_window_count: usize,
        retained_publish_footprint: usize,
        state_attempts_len: usize,
        windows_len: usize,
    }

    struct LocalRollbackPreflightGate {
        refuse_preflight: Cell<bool>,
        observed: RefCell<Option<ObservedPreflight>>,
    }

    impl LocalRollbackPreflightGate {
        fn new(refuse_preflight: bool) -> Self {
            Self {
                refuse_preflight: Cell::new(refuse_preflight),
                observed: RefCell::new(None),
            }
        }
    }

    impl CoreAdmissionGate for LocalRollbackPreflightGate {
        fn check_request_size(&self, _report: &WorldReportV4) -> AdmissionGateDecision {
            AdmissionGateDecision::Allow
        }

        fn check_preflight(
            &self,
            report: &WorldReportV4,
            facts: &PreflightGateFacts<'_>,
        ) -> AdmissionGateDecision {
            *self.observed.borrow_mut() = Some(ObservedPreflight {
                effective_command: facts.effective_command.cloned(),
                intent_desired_count: facts.intent_desired_count,
                home_intent_count: facts.home_intent_count,
                domain_count: facts.domain_count,
                screen_count: facts.screen_count,
                staged_window_count: facts.staged_window_count,
                retained_publish_footprint: facts.retained_publish_footprint,
                state_attempts_len: report.state_attempts.len(),
                windows_len: report.windows.len(),
            });
            if self.refuse_preflight.get() {
                AdmissionGateDecision::Refuse
            } else {
                AdmissionGateDecision::Allow
            }
        }

        fn check_exact_inner(
            &self,
            _reply: &crate::world_report::WorldReplyV4,
        ) -> ExactInnerDecision {
            ExactInnerDecision::Allow(ExactInnerCheck::new(0))
        }

        fn check_future_reserve(
            &self,
            _reply: &crate::world_report::WorldReplyV4,
            _facts: &FutureReserveGateFacts,
            _exact: ExactInnerCheck,
        ) -> AdmissionGateDecision {
            AdmissionGateDecision::Allow
        }
    }

    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let on_reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(on_reply.intent_desired.len(), 1);
    let rev = binding_rev(&engine, "win-a");
    let (value, authority, seq) = target_row(&on_reply, "win-a").expect("pending target");
    assert_eq!((value, seq), (true, Some(1)));
    assert_eq!(authority, ScopeAuthority::Controlled);
    assert_eq!(engine.world.intent.intent_desired.len(), 1);
    let empty = observe(3, vec![fact("win-a", "out-a", 0)]);
    assert!(empty.state_attempts.is_empty());
    assert_eq!(engine.world.intent.intent_desired.len(), 1);
    let logical = engine.world.layout.domain_keys().len();
    let staged = engine.world.staged.facts.len() + engine.world.staged.held_windows.len();
    let retained = engine.world.retained_publish_footprint();
    let report = refused_proof(
        3,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
        "win-a",
        true,
        rev,
        false,
    );
    let revision = engine.state_revision();
    let binding_before = rollback_binding(&engine, "win-a");
    assert!(!binding_before.spent);
    assert!(!binding_before.sticky_meta().expect("meta").followup_done);
    let restored = engine.world.intent.restored_sticky.clone();
    let saved = engine.world.intent.intent_desired.clone();
    let floats = engine.world.intent.restored_floats.clone();
    let highwater = engine.world.command_highwater;
    let gate = LocalRollbackPreflightGate::new(true);
    let res = engine
        .handle_report_with_gate_and_prepare(&report, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {});
    assert!(res.dispositions.is_empty());
    match res.outcome {
        WorldOutcome::Rejected { kind, .. } => assert_eq!(kind, KIND_REPLY_SIZE),
        other => panic!("expected reply-oversize, got {other:?}"),
    }
    assert_eq!(
        *gate.observed.borrow(),
        Some(ObservedPreflight {
            effective_command: None,
            intent_desired_count: 1,
            home_intent_count: 0,
            domain_count: logical,
            screen_count: 1,
            staged_window_count: staged,
            retained_publish_footprint: retained,
            state_attempts_len: 1,
            windows_len: 2,
        })
    );
    assert_eq!(engine.state_revision(), revision, "refusal mutates nothing");
    assert_eq!(rollback_binding(&engine, "win-a"), binding_before);
    assert_eq!(engine.world.intent.restored_sticky, restored);
    assert_eq!(engine.world.intent.intent_desired, saved);
    assert_eq!(engine.world.intent.restored_floats, floats);
    assert_eq!(engine.world.command_highwater, highwater);
    gate.refuse_preflight.set(false);
    let retry = refused_proof(
        3,
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        true,
        rev,
        false,
    );
    let retry_outcome = engine
        .handle_report_with_gate_and_prepare(&retry, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome;
    let reply = match retry_outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted retry, got {other:?}"),
    };
    assert_eq!(
        *gate.observed.borrow(),
        Some(ObservedPreflight {
            effective_command: None,
            intent_desired_count: 1,
            home_intent_count: 0,
            domain_count: logical,
            screen_count: 1,
            staged_window_count: staged,
            retained_publish_footprint: retained,
            state_attempts_len: 1,
            windows_len: 1,
        })
    );
    assert_eq!(
        reply.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: None,
        }]
    );
    let done = rollback_binding(&engine, "win-a");
    assert_eq!(done.disposition, AttemptOutcome::RefusedProven);
    assert!(done.sticky_meta().expect("meta").followup_done);
}

#[test]
fn native_rollback_queue_cap_refuses_at_cap_preserving_queue() {
    // Whole-map rowcap: a full retained map refuses genuinely new windows
    // before mutation, while same-key replacement (including rollback)
    // stays allowed at the cap.
    use crate::world_engine::KIND_SNAPSHOT;
    use crate::world_report::MAX_INTENT_DESIRED;
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    for i in 0..MAX_INTENT_DESIRED - 1 {
        let id = WindowId(format!("win-q-{i:05}"));
        engine.world.intent.intent_desired.insert(id.clone(), None);
        engine.world.workspace.members.insert(
            id,
            crate::world_members::MemberState {
                home: crate::session::DomainKey {
                    output: crate::directional::OutputId("out-a".to_owned()),
                    workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
                },
                floating: false,
                minimized: false,
                geometry: None,
            },
        );
    }
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    // Same-key rollback at the cap succeeds: the retained target is
    // replaced in place, never growing the map.
    let reply = accepted(
        &mut engine,
        &refused_proof(
            3,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            true,
            rev,
            false,
        ),
    );
    assert_eq!(
        reply
            .intent_desired
            .iter()
            .find(|d| d.win == WindowId("win-a".to_owned())),
        Some(&IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: None,
        }),
        "rollback replaces at cap"
    );
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    assert!(
        rollback_binding(&engine, "win-a")
            .sticky_meta()
            .expect("meta")
            .followup_done,
        "rollback marks done at cap"
    );
    // A genuinely new window at the cap refuses before mutation.
    let new_report = cmd(
        4,
        2,
        vec![fact("win-a", "out-a", 0), fact("win-new", "out-a", 100)],
        set_sticky("win-new", true),
    );
    let revision = engine.state_revision();
    match engine.handle_report(&new_report, &[]).0 {
        WorldOutcome::Rejected { kind, message } => {
            assert_eq!(kind, KIND_SNAPSHOT);
            assert_eq!(message, "section-over-cap");
        }
        other => panic!("expected rowcap refusal, got {other:?}"),
    }
    assert_eq!(engine.state_revision(), revision, "refusal mutates nothing");
    assert_eq!(
        engine.world.intent.intent_desired.len(),
        MAX_INTENT_DESIRED,
        "refusal drops nothing"
    );
}

#[test]
fn native_rollback_cap_blocked_retains_proof_without_fencing_sibling() {
    // Option A (User 2026-11-18): a proven native sticky refusal for A
    // with no retained save entry at a full map holds A's pending proof
    // without adopting `sticky_saved_incomplete`, so freeing capacity
    // lets B proceed normally (while A is held/unready), same-key
    // replacement stays allowed at capacity, and A's record-free retry
    // completes exactly once when A becomes eligible with capacity.
    use crate::world_attempts::{AttemptDisposition, PropertyAttempt};
    use crate::world_engine::KIND_SNAPSHOT;
    use crate::world_report::MAX_INTENT_DESIRED;

    let mut engine = native_engine();
    let win_a = WindowId("win-a".to_owned());
    let win_b = WindowId("win-b".to_owned());
    let boot = accepted(
        &mut engine,
        &bootstrap(vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)]),
    );
    let mut ring: Vec<String> = boot
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    ring.sort();
    assert!(ring.len() >= 2, "single screen still rings: {ring:?}");
    let fill_ws = ring[1].clone();
    let home_a = engine
        .world
        .workspace
        .members
        .get(&win_a)
        .expect("win-a member")
        .home
        .clone();

    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
            WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(fill_ws.clone()),
                tiled: false,
            },
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
            set_sticky("win-a", true),
        ),
    );
    let rev_a = binding_rev(&engine, "win-a");

    // Fault injection: A has a live native sticky binding, no retained
    // save entry, and the save map is full.
    engine.world.intent.intent_desired.remove(&win_a);
    for i in 0..MAX_INTENT_DESIRED {
        let id = WindowId(format!("win-fill-{i:05}"));
        engine
            .world
            .intent
            .intent_desired
            .insert(id.clone(), Some(IntentData::new(Some(false), None)));
        if i < MAX_INTENT_DESIRED - 2 {
            engine.world.workspace.members.insert(
                id,
                crate::world_members::MemberState {
                    home: crate::session::DomainKey {
                        output: OutputId("out-a".to_owned()),
                        workspace: crate::directional::WorkspaceId(fill_ws.clone()),
                    },
                    floating: false,
                    minimized: false,
                    geometry: None,
                },
            );
        }
    }
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    assert!(!engine.world.intent.intent_desired.contains_key(&win_a));
    assert!(!engine.world.intent.sticky_saved_incomplete);

    // Keep the last two filler intent-only lifetimes live as sticky facts so
    // `members` stays at 10,000 while `intent_desired` stays at MAX_INTENT_DESIRED.
    let with_intent_tail = |mut rows: Vec<crate::world_report::WindowFact>| {
        let mut s1 = fact("win-fill-09998", "out-a", 500);
        s1.sticky = Some(true);
        let mut s2 = fact("win-fill-09999", "out-a", 600);
        s2.sticky = Some(true);
        rows.push(s1);
        rows.push(s2);
        rows
    };

    // A receives a proven refusal at the full map: rollback is blocked
    // by capacity, retaining A's pending proof without latching the
    // generation-wide `sticky_saved_incomplete` fence.
    let a_refused = accepted(
        &mut engine,
        &refused_proof(
            4,
            with_intent_tail(vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)]),
            "win-a",
            true,
            rev_a,
            false,
        ),
    );
    assert!(!engine.world.intent.sticky_saved_incomplete);
    assert!(!engine.world.intent.intent_desired.contains_key(&win_a));
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    assert!(
        !a_refused.intent_desired.iter().any(|row| row.win == win_a),
        "blocked rollback emits no save for A"
    );
    let a_binding = rollback_binding(&engine, "win-a");
    assert!(a_binding.spent);
    assert_eq!(a_binding.disposition, AttemptOutcome::RefusedProven);
    assert_eq!(
        a_binding
            .pending
            .as_ref()
            .and_then(PropertyAttempt::as_state)
            .map(|evidence| evidence.disposition),
        Some(AttemptDisposition::Refused),
        "A retains pending refusal proof"
    );
    assert!(!a_binding.sticky_meta().expect("meta").followup_done);
    assert!(
        engine
            .world
            .workspace
            .members
            .get(&win_a)
            .expect("win-a member")
            .floating,
        "A stays floating while rollback is blocked"
    );

    // Normal cap gate: B is still refused while the map is full, and
    // a spurious attempt for A never replaces A's retained refusal proof.
    let b_at_cap = cmd(
        5,
        3,
        with_intent_tail(vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)]),
        set_sticky("win-b", true),
    );
    match engine.handle_report(&b_at_cap, &[]).0 {
        WorldOutcome::Rejected { kind, message } => {
            assert_eq!(kind, KIND_SNAPSHOT);
            assert_eq!(message, "section-over-cap");
        }
        other => panic!("expected cap refusal for B at full map, got {other:?}"),
    }
    let mut spurious_a = observe(
        5,
        with_intent_tail(vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)]),
    );
    spurious_a.state_attempts = vec![sticky_attempt(
        "win-a",
        true,
        rev_a,
        FrameSetter::Accepted,
        Some(false),
        Some(true),
    )];
    accepted(&mut engine, &spurious_a);
    assert_eq!(
        rollback_binding(&engine, "win-a")
            .pending
            .as_ref()
            .and_then(PropertyAttempt::as_state)
            .map(|evidence| evidence.disposition),
        Some(AttemptDisposition::Refused),
        "spurious attempt never replaces A's retained refusal proof"
    );
    assert!(!engine.world.intent.sticky_saved_incomplete);

    // Free one slot via real report ingress while holding A unready
    // (minimized) so A's per-window gate holds and does not claim the
    // freed slot before B.
    let mut held_a = fact("win-a", "out-a", 0);
    held_a.minimized = Some(true);
    let mut free_for_b = observe(
        6,
        with_intent_tail(vec![held_a.clone(), fact("win-b", "out-a", 400)]),
    );
    free_for_b.closed = vec![WindowId("win-fill-00000".to_owned())];
    accepted(&mut engine, &free_for_b);
    assert_eq!(
        engine.world.intent.intent_desired.len(),
        MAX_INTENT_DESIRED - 1
    );
    assert!(
        !rollback_binding(&engine, "win-a")
            .sticky_meta()
            .expect("meta")
            .followup_done
    );

    // Establish B native sticky: A's blocked rollback does not fence B.
    let (b_reply, b_settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            7,
            3,
            with_intent_tail(vec![held_a.clone(), fact("win-b", "out-a", 400)]),
            set_sticky("win-b", true),
        ),
    );
    assert_eq!(b_settlements.len(), 1);
    assert!(matches!(
        b_settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    assert_eq!(
        target_row(&b_reply, "win-b"),
        Some((true, ScopeAuthority::Controlled, Some(3)))
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&win_b)
            .and_then(|entry| entry.clone()),
        Some(IntentData::new(Some(true), Some(false)))
    );
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    assert!(!engine.world.intent.sticky_saved_incomplete);

    // Same-key replacement at capacity stays allowed for B even while
    // A's refusal proof remains pending.
    let (b_replace_reply, b_replace_settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            8,
            4,
            with_intent_tail(vec![held_a, fact("win-b", "out-a", 400)]),
            set_sticky("win-b", false),
        ),
    );
    assert_eq!(b_replace_settlements.len(), 1);
    assert!(matches!(
        b_replace_settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    assert_eq!(
        target_row(&b_replace_reply, "win-b"),
        Some((false, ScopeAuthority::Controlled, Some(4)))
    );
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);

    // Free another slot and make A eligible on a record-free report:
    // A's pending refusal completes its rollback exactly once.
    let mut a_recovers = observe(
        9,
        with_intent_tail(vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)]),
    );
    a_recovers.closed = vec![WindowId("win-fill-00001".to_owned())];
    let recovered = accepted(&mut engine, &a_recovers);
    assert!(
        recovered.intent_desired.contains(&IntentDesire {
            win: win_a.clone(),
            data: None,
        }),
        "A emits null-clear rollback on record-free recovery: {:?}",
        recovered.intent_desired
    );
    assert_eq!(
        engine.world.intent.intent_desired.get(&win_a),
        Some(&None),
        "A null-clear retained"
    );
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    assert!(!engine.world.intent.restored_sticky.contains_key(&win_a));
    let a_member = engine
        .world
        .workspace
        .members
        .get(&win_a)
        .expect("win-a member");
    assert_eq!(a_member.home, home_a);
    assert!(!a_member.floating, "A returns to original tile");
    let a_done = rollback_binding(&engine, "win-a");
    assert_eq!(a_done.disposition, AttemptOutcome::RefusedProven);
    assert!(a_done.sticky_meta().expect("meta").followup_done);
    assert!(!engine.world.intent.sticky_saved_incomplete);

    // Subsequent observation repeats nothing.
    let repeat = accepted(
        &mut engine,
        &observe(
            10,
            with_intent_tail(vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)]),
        ),
    );
    assert_eq!(repeat.intent_desired, recovered.intent_desired);
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(win_a.clone(), StateProperty::Sticky)),
        "inert proven refusal retires after its followup completes"
    );
    assert_eq!(
        target_row(&repeat, "win-b"),
        Some((false, ScopeAuthority::Controlled, Some(4)))
    );
}

#[test]
fn native_rollback_ledger_cap_holds_proof_for_retry() {
    use crate::world_report::MAX_INTENT_RECORDS;
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    // OFF snapshots the ON sticky provenance, then the runtime entry is
    // pruned (departure fence) so the refusal restore would regrow the
    // joint ledger past the cap.
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    engine
        .world
        .intent
        .restored_sticky
        .remove(&WindowId("win-a".to_owned()));
    let need = MAX_INTENT_RECORDS.saturating_sub(engine.tx(|tx| tx.intent_ledger_used()));
    for i in 0..need {
        engine
            .world
            .intent
            .restored_sticky
            .insert(WindowId(format!("win-l-{i:05}")), false);
    }
    assert_eq!(engine.tx(|tx| tx.intent_ledger_used()), MAX_INTENT_RECORDS);
    accepted(
        &mut engine,
        &refused_proof(
            4,
            vec![sticky_fact("win-a", "out-a", 0, Some(true))],
            "win-a",
            false,
            rev,
            true,
        ),
    );
    assert!(
        !rollback_binding(&engine, "win-a")
            .sticky_meta()
            .expect("meta")
            .followup_done,
        "ledger breach holds proof for retry"
    );
    assert!(
        engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "ledger hold keeps retained target"
    );
}

#[test]
fn native_off_overlay_deferred_restick_holds_until_fresh_false() {
    // Overlay-deferred Applied proof must not unlock the dependent tile
    // while the current raw still reads sticky: the generic settlement
    // ignores the fullscreen overlay (readability only gates
    // min/held/domain), so the binding turns Applied while the followup
    // waits. An external restick once the overlay lifts retains that
    // stale proof with no landing, no save, and no completion; only a
    // record-free fresh `Some(false)` recovers.
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    let dest = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding")
        .sticky_meta()
        .expect("meta")
        .dest
        .clone();
    // Overlay proof: readable sticky false classifies Applied, but the
    // fullscreen overlay defers the dependent followup.
    let mut overlay = sticky_fact("win-a", "out-a", 0, Some(false));
    overlay.fullscreen = Some(true);
    let mut proof = observe(4, vec![overlay]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let proof_reply = accepted(&mut engine, &proof);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_eq!(binding.disposition, AttemptOutcome::Applied);
    assert!(binding.spent);
    assert!(
        !binding.sticky_meta().expect("meta").followup_done,
        "overlay defers the dependent landing"
    );
    assert_eq!(proof_reply.intent_desired.len(), 1);
    assert_eq!(
        proof_reply.intent_desired[0].data,
        Some(IntentData::new(Some(false), None))
    );
    let home_before = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member")
        .home
        .clone();
    // External restick once the overlay lifts: the stale Applied proof
    // must not clear semantic sticky or tile.
    let restick = accepted(
        &mut engine,
        &observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(true))]),
    );
    let held = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_eq!(held.disposition, AttemptOutcome::Applied);
    assert!(
        held.spent,
        "original attempt stays spent with no new target"
    );
    assert_eq!(held.target.revision, rev, "no new target minted");
    assert_eq!(held.sticky_meta().expect("meta").command_seq, Some(2));
    assert!(
        !held.sticky_meta().expect("meta").followup_done,
        "restick retains proof with no completion"
    );
    assert!(
        engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned())),
        "semantic sticky survives the restick"
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(member.home, home_before, "no home change on restick");
    assert!(member.floating, "no tile landing on restick");
    assert_eq!(restick.intent_desired.len(), 1, "restick projects retained");
    assert_eq!(
        restick.intent_desired[0].data,
        Some(IntentData::new(Some(false), None))
    );
    let (_, authority, seq) = target_row(&restick, "win-a").expect("target retained");
    assert_eq!(seq, Some(2), "spent target keeps the original command");
    assert_ne!(
        authority,
        ScopeAuthority::Controlled,
        "spent target never Controlled"
    );
    // Record-free fresh false recovers exactly once with no extra save.
    let recovered = accepted(
        &mut engine,
        &observe(6, vec![sticky_fact("win-a", "out-a", 0, Some(false))]),
    );
    let done = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_eq!(done.disposition, AttemptOutcome::Applied);
    assert!(done.sticky_meta().expect("meta").followup_done);
    assert_eq!(recovered.intent_desired.len(), 1, "followup retains");
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert_eq!(member.home, dest);
    assert!(!member.floating, "fresh false lands the requested tile");
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    let (_, authority, seq) = target_row(&recovered, "win-a").expect("target retained");
    assert_eq!(seq, Some(2));
    assert_ne!(
        authority,
        ScopeAuthority::Controlled,
        "spent target never Controlled"
    );
}

#[test]
fn native_toggle_float_overlay_deferred_null_holds_until_false() {
    // ToggleFloat clear defers the same way under an overlay; a current
    // unknown (`sticky: null`) after the overlay lifts must hold like a
    // restick, and only a fresh `Some(false)` lands the tile base.
    let mut engine = native_engine();
    let mut adopted = fact("win-a", "out-a", 0);
    adopted.sticky = Some(true);
    accepted(&mut engine, &bootstrap(vec![adopted.clone()]));
    accepted(
        &mut engine,
        &cmd(2, 1, vec![adopted.clone()], toggle_float("win-a")),
    );
    let rev = binding_rev(&engine, "win-a");
    let mut overlay = sticky_fact("win-a", "out-a", 0, Some(false));
    overlay.fullscreen = Some(true);
    let mut proof = observe(3, vec![overlay]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let deferred = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_eq!(deferred.disposition, AttemptOutcome::Applied);
    assert!(
        !deferred.sticky_meta().expect("meta").followup_done,
        "overlay defers the toggle-float landing"
    );
    // Unknown current: no landing, no completion.
    let win = WindowId("win-a".to_owned());
    let home_before = engine
        .world
        .workspace
        .members
        .get(&win)
        .expect("member")
        .home
        .clone();
    let nulled = accepted(
        &mut engine,
        &observe(4, vec![sticky_fact("win-a", "out-a", 0, None)]),
    );
    let held = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert!(
        !held.sticky_meta().expect("meta").followup_done,
        "null current retains proof"
    );
    assert_eq!(nulled.intent_desired.len(), 1, "observation retains");
    assert!(
        engine.world.intent.restored_sticky.contains_key(&win),
        "semantic sticky survives the unknown observation"
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&win)
            .and_then(|e| e.clone()),
        Some(IntentData::new(Some(false), None)),
        "requested tile base saved, never rewritten"
    );
    let member = engine.world.workspace.members.get(&win).expect("member");
    assert_eq!(member.home, home_before, "no home change on null");
    assert!(
        !engine.world.is_tiled_window_any(&win),
        "no tile landing while proof is retained"
    );
    let (_, authority, seq) = target_row(&nulled, "win-a").expect("target retained");
    assert_eq!(seq, Some(1));
    assert_ne!(
        authority,
        ScopeAuthority::Controlled,
        "spent target never Controlled"
    );
    // Fresh false lands the tile base exactly once.
    let recovered = accepted(
        &mut engine,
        &observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(false))]),
    );
    let done = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert!(done.sticky_meta().expect("meta").followup_done);
    assert_eq!(recovered.intent_desired.len(), 1, "followup retains");
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(!member.floating, "toggle-float clear lands the tile base");
}

#[test]
fn native_off_overlay_deferred_null_then_false_recovers() {
    // OFF variant of the delayed-proof hold: overlay-deferred Applied,
    // then a null (supported unknown) observation holds, then a fresh
    // `Some(false)` recovers with no extra save.
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let rev = binding_rev(&engine, "win-a");
    let mut overlay = sticky_fact("win-a", "out-a", 0, Some(false));
    overlay.maximized = Some(true);
    let mut proof = observe(4, vec![overlay]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let deferred = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_eq!(deferred.disposition, AttemptOutcome::Applied);
    assert!(
        !deferred.sticky_meta().expect("meta").followup_done,
        "maximized overlay defers the dependent landing"
    );
    let win = WindowId("win-a".to_owned());
    let home_before = engine
        .world
        .workspace
        .members
        .get(&win)
        .expect("member")
        .home
        .clone();
    let nulled = accepted(
        &mut engine,
        &observe(5, vec![sticky_fact("win-a", "out-a", 0, None)]),
    );
    let held = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert!(
        !held.sticky_meta().expect("meta").followup_done,
        "null current retains proof"
    );
    assert_eq!(nulled.intent_desired.len(), 1, "observation retains");
    assert!(
        engine.world.intent.restored_sticky.contains_key(&win),
        "semantic sticky survives the unknown observation"
    );
    let member = engine.world.workspace.members.get(&win).expect("member");
    assert_eq!(member.home, home_before, "no home change on null");
    assert!(
        !engine.world.is_tiled_window_any(&win),
        "no tile landing while proof is retained"
    );
    let (_, authority, seq) = target_row(&nulled, "win-a").expect("target retained");
    assert_eq!(seq, Some(2));
    assert_ne!(
        authority,
        ScopeAuthority::Controlled,
        "spent target never Controlled"
    );
    let recovered = accepted(
        &mut engine,
        &observe(6, vec![sticky_fact("win-a", "out-a", 0, Some(false))]),
    );
    let done = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding");
    assert_eq!(done.disposition, AttemptOutcome::Applied);
    assert!(done.sticky_meta().expect("meta").followup_done);
    assert_eq!(recovered.intent_desired.len(), 1, "followup retains");
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(!member.floating, "fresh false lands the requested tile");
}

fn insert_generic_binding(
    engine: &mut WorldEngine,
    window: &str,
    property: StateProperty,
    value: bool,
    revision: u64,
) {
    engine.world.settlement.retained_states.insert(
        (WindowId(window.to_owned()), property),
        crate::world_state::RetainedStateBinding {
            target: crate::world_state::RetainedStateTarget {
                window: WindowId(window.to_owned()),
                property,
                value,
                revision,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: crate::world_state::StateBindingMeta::Unattributed,
        },
    );
}

fn rehandshake_local(engine: &mut WorldEngine) {
    let reply = engine.handshake(&crate::connection::HandshakeRequest {
        adapter: "adapter-2".to_owned(),
        request: "handshake-2".to_owned(),
        application_identity: crate::connection::ApplicationIdentity {
            app_id: Some("example.app".to_owned()),
            executable: Some("example".to_owned()),
            process_id: Some("pid-own-1".to_owned()),
        },
        capabilities: crate::connection::HostCapabilities {
            native_sticky: true,
            ..Default::default()
        },
    });
    assert!(reply.kind.is_none());
    let generation = reply.generation.expect("generation");
    let settings = engine.handle_settings(&crate::connection::SettingsRequest {
        adapter: "adapter-2".to_owned(),
        generation,
        request: "post-handshake-settings".to_owned(),
        revision: 0,
        values: vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String(
                crate::workspace_scope::WORKSPACE_MODE_TOKENS[0].to_owned(),
            ),
        )],
    });
    assert!(settings.is_some());
}

#[test]
fn native_binding_cap_replacement_allowed_but_distinct_refused_atomic() {
    use crate::world_state::MAX_RETAINED_STATE_BINDINGS;
    // Same-window replacement at the exact bound mints through the real
    // native producer: 39,999 other-property fillers plus the live sticky
    // binding fill the map, and a fresh SetSticky on that window replaces.
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let need = MAX_RETAINED_STATE_BINDINGS - engine.world.settlement.retained_states.len();
    assert_eq!(need, MAX_RETAINED_STATE_BINDINGS - 1);
    for i in 0..need {
        insert_generic_binding(
            &mut engine,
            &format!("win-fill-{i:05}"),
            StateProperty::Fullscreen,
            false,
            1,
        );
    }
    assert_eq!(
        engine.world.settlement.retained_states.len(),
        MAX_RETAINED_STATE_BINDINGS,
        "exact bound before replacement"
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let binding = rollback_binding(&engine, "win-a");
    assert!(!binding.spent);
    assert!(!binding.target.value);
    assert_eq!(binding.sticky_meta().expect("meta").command_seq, Some(2));
    assert_eq!(reply.intent_desired.len(), 1);

    // Distinct new binding at the cap refuses with a typed result: the
    // observation still issues (revision +1, sequence consumed), no save
    // staged, no binding minted for the refused subject.
    let mut capped = native_engine();
    accepted(
        &mut capped,
        &bootstrap(vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)]),
    );
    accepted(
        &mut capped,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
            set_sticky("win-a", true),
        ),
    );
    let need = MAX_RETAINED_STATE_BINDINGS - capped.world.settlement.retained_states.len();
    for i in 0..need {
        insert_generic_binding(
            &mut capped,
            &format!("win-cap-{i:05}"),
            StateProperty::Fullscreen,
            false,
            1,
        );
    }
    assert_eq!(
        capped.world.settlement.retained_states.len(),
        MAX_RETAINED_STATE_BINDINGS
    );
    let revision = capped.state_revision();
    let saved = capped.world.intent.intent_desired.clone();
    let restored = capped.world.intent.restored_sticky.clone();
    let refused_obs = cmd(
        3,
        2,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
        set_sticky("win-b", true),
    );
    // Commandless control with the same observation: the refusal must
    // converge identically apart from the consumed sequence and typed
    // result. Synthetic filler bindings are not observation-live, so the
    // adoption path legitimately prunes them on either path.
    let mut control = capped.clone();
    let mut control_obs = refused_obs.clone();
    control_obs.command = None;
    control_obs.command_seq = None;
    let _ = control.handle_report(&control_obs, &[]).0;
    match capped.handle_report(&refused_obs, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    crate::world_report::CommandRejectKind::OperationRefused
                ),
                "expected cap refusal"
            );
        }
        (other, _) => panic!("expected cap refusal, got {other:?}"),
    }
    assert_eq!(capped.state_revision(), revision + 1, "refusal issues");
    assert_eq!(capped.world.command_highwater, Some(2), "command consumed");
    assert_eq!(capped.world.intent.intent_desired, saved);
    assert_eq!(capped.world.intent.restored_sticky, restored);
    // Synthetic filler bindings are not observation-live, so the adoption
    // path legitimately prunes them; the refusal must converge with the
    // commandless control, minting no binding past the cap for the
    // refused subject.
    assert_eq!(
        capped.world.settlement.retained_states, control.world.settlement.retained_states,
        "refusal converges with the commandless control"
    );
    assert!(
        capped.world.settlement.retained_states.len() <= MAX_RETAINED_STATE_BINDINGS,
        "no insertion past the cap"
    );
    assert!(
        !capped
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-b".to_owned()), StateProperty::Sticky)),
        "no binding minted past the cap"
    );
    assert!(
        capped
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "retained survives cap refusal"
    );
}

#[test]
fn native_producer_lifecycle_close_own_handshake_and_incomplete_retains() {
    // Explicit close prunes the native sticky binding.
    let mut engine = native_engine();
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
    );
    let mut closed = observe(3, vec![]);
    closed.closed = vec![WindowId("win-a".to_owned())];
    let reply = accepted(&mut engine, &closed);
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Sticky)),
        "explicit close prunes the producer target"
    );
    assert!(
        target_row(&reply, "win-a").is_none(),
        "closed window publishes no target"
    );

    // Known own-process fact prunes the binding.
    let mut owned = native_engine();
    accepted(&mut owned, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut owned,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let mut own_fact = fact("win-a", "out-a", 0);
    own_fact.process_id = Some("test-own-pid".to_owned());
    accepted(&mut owned, &observe(3, vec![own_fact]));
    assert!(
        !owned
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Sticky)),
        "own-process fact prunes the producer target"
    );

    // Handshake resets to a fresh engine with no retained targets.
    let mut re = native_engine();
    accepted(&mut re, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut re,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    rehandshake_local(&mut re);
    assert!(
        re.world.settlement.retained_states.is_empty(),
        "handshake clears producer targets"
    );

    // Incomplete inventory retains a spent proof with metadata, record-free.
    let mut gapped = native_engine();
    accepted(&mut gapped, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut gapped,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let rev = binding_rev(&gapped, "win-a");
    let mut threw = observe(3, vec![fact("win-a", "out-a", 0)]);
    threw.state_attempts = vec![sticky_attempt(
        "win-a",
        true,
        rev,
        FrameSetter::Threw,
        Some(false),
        Some(false),
    )];
    accepted(&mut gapped, &threw);
    let spent = rollback_binding(&gapped, "win-a");
    assert!(spent.spent);
    assert_eq!(spent.disposition, AttemptOutcome::PossiblyExecuted);
    let saved = gapped.world.intent.intent_desired.clone();
    let mut incomplete = observe(4, vec![fact("win-a", "out-a", 0)]);
    incomplete.inventory_complete = false;
    let reply = accepted(&mut gapped, &incomplete);
    assert_eq!(reply.intent_desired.len(), 1, "incomplete retains");
    let held = rollback_binding(&gapped, "win-a");
    assert!(held.spent, "incomplete retains the spent proof");
    assert_eq!(held.disposition, AttemptOutcome::PossiblyExecuted);
    assert_eq!(
        held.pending
            .as_ref()
            .and_then(crate::world_attempts::PropertyAttempt::as_state)
            .map(|evidence| evidence.disposition),
        Some(crate::world_attempts::AttemptDisposition::Threw),
        "incomplete retains the exact proof"
    );
    assert!(held.sticky_meta().is_some(), "metadata retained");
    assert!(!held.sticky_meta().expect("meta").followup_done);
    assert_eq!(
        gapped.world.intent.intent_desired, saved,
        "records untouched"
    );
    let (_, authority, seq) = target_row(&reply, "win-a").expect("target retained");
    assert_eq!(seq, Some(1));
    assert_ne!(authority, ScopeAuthority::Controlled);
}

#[test]
fn native_two_output_isolation_and_generic_binding_emits_no_target() {
    // Two outputs: a native command targets only the selected window; the
    // ordinary window on the other output stays untouched with no leak.
    let mut engine = native_engine();
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            vec![],
            "",
            None,
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            vec![],
            "",
            Some(1),
            Some(set_sticky("win-a", true)),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    let (value, authority, seq) = target_row(&reply, "win-a").expect("target");
    assert_eq!((value, seq), (true, Some(1)));
    assert_eq!(authority, ScopeAuthority::Controlled);
    assert!(
        target_row(&reply, "win-b").is_none(),
        "untargeted output window leaks no StateTarget"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-b".to_owned()), StateProperty::Sticky))
    );
    let other = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-b".to_owned()))
        .expect("member");
    assert_eq!(other.home.output, OutputId("out-b".to_owned()));
    assert!(!other.floating, "ordinary window untouched");

    // Generic producer binding without sticky metadata never publishes.
    let mut generic = native_engine();
    accepted(&mut generic, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let rev = generic.state_revision() + 1;
    insert_generic_binding(&mut generic, "win-a", StateProperty::Sticky, true, rev);
    let reply = accepted(&mut generic, &observe(2, vec![fact("win-a", "out-a", 0)]));
    assert!(
        target_row(&reply, "win-a").is_none(),
        "meta-less binding publishes no StateTarget"
    );
}

#[test]
fn native_unmatched_proof_never_lands_or_rewrites() {
    // Revision, property, and value mismatches never settle the OFF hold:
    // the binding stays unspent, the tile never lands, raw facts untouched.
    // Case 0: wrong revision. Case 1: wrong property. Case 2: wrong value.
    for case in 0..3 {
        let mut engine = native_engine();
        accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
        accepted(
            &mut engine,
            &cmd(
                2,
                1,
                vec![fact("win-a", "out-a", 0)],
                set_sticky("win-a", true),
            ),
        );
        accepted(
            &mut engine,
            &cmd(
                3,
                2,
                vec![fact("win-a", "out-a", 0)],
                set_sticky("win-a", false),
            ),
        );
        let rev = binding_rev(&engine, "win-a");
        let attempt = match case {
            0 => sticky_attempt(
                "win-a",
                false,
                rev + 100,
                FrameSetter::Accepted,
                Some(true),
                Some(false),
            ),
            1 => crate::world_report::StateAttempt {
                window: WindowId("win-a".to_owned()),
                property: StateProperty::Maximized,
                target: false,
                revision: rev,
                disposition: FrameSetter::Accepted,
                pre: Some(false),
                post: Some(false),
                attempt_ms: 7,
            },
            _ => sticky_attempt(
                "win-a",
                true,
                rev,
                FrameSetter::Accepted,
                Some(false),
                Some(true),
            ),
        };
        let mut proof = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
        proof.state_attempts = vec![attempt];
        let reply = accepted(&mut engine, &proof);
        assert_eq!(
            reply.intent_desired.len(),
            1,
            "mismatch mints nothing {case}"
        );
        assert_eq!(
            reply.intent_desired[0].data,
            Some(IntentData::new(Some(false), None)),
            "mismatch mints nothing {case}"
        );
        let binding = rollback_binding(&engine, "win-a");
        assert!(!binding.spent, "binding remains unspent {case}");
        assert_eq!(
            binding.disposition,
            AttemptOutcome::Unattempted,
            "no settlement {case}"
        );
        assert!(
            !binding.sticky_meta().expect("meta").followup_done,
            "no landing {case}"
        );
        let member = engine
            .world
            .workspace
            .members
            .get(&WindowId("win-a".to_owned()))
            .expect("member");
        assert!(member.floating, "off hold keeps float {case}");
        assert_eq!(
            engine
                .world
                .staged
                .facts
                .get(&WindowId("win-a".to_owned()))
                .and_then(|row| row.sticky),
            Some(false),
            "raw facts never rewritten {case}"
        );
        let (value, authority, seq) = target_row(&reply, "win-a").expect("target");
        assert_eq!(
            (value, seq),
            (false, Some(2)),
            "original target kept {case}"
        );
        assert_eq!(authority, ScopeAuthority::Controlled);
    }
}

#[test]
fn pending_window_transfer_holds_sticky_publication() {
    // Mint through SetSticky, then stage a same-window pending flight:
    // the real Send route refuses this sticky window. Hold and recovery
    // must retain the unspent tuple; another window's flight must not gate it.
    let mut engine = native_engine();
    let boot = accepted(
        &mut engine,
        &bootstrap(vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)]),
    );
    let mut ring: Vec<String> = boot
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    ring.sort();
    assert!(ring.len() >= 2, "single screen still rings: {ring:?}");
    let minted = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
            set_sticky("win-a", true),
        ),
    );
    let (_, minted_authority, _) = target_row(&minted, "win-a").expect("entry target");
    assert_eq!(minted_authority, ScopeAuthority::Controlled);
    let rev = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding")
        .target
        .revision;
    engine
        .world
        .settlement
        .retained
        .push(crate::world_engine::RetainedTransfer {
            target: crate::world_report::TransferTarget {
                operation_id: "op-2".to_owned(),
                kind: crate::world_report::TransferKind::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: ring[1].clone(),
                follow: false,
                held: false,
            },
            policy: false,
            fresh_placement: false,
            command_seq: None,
            source_output: OutputId("out-a".to_owned()),
            source_workspace: ring[0].clone(),
            members: Vec::new(),
            migration_refill: None,
            migration_parent_op: None,
            migration_initial_empty: false,
            migration_source_index: None,
            migration_source_view: None,
            migration_target_view: None,
            migration_terminal: None,
            migration_selection_rev: None,
            pending_member: None,
            member_predecessors: Vec::new(),
            predecessor_overflowed: false,
            pending_members: std::collections::BTreeMap::new(),
            pending_view: None,
            detached_destination: None,
            swap: None,
        });
    let sent = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
            // The legacy views echo has no v4 slot; the member attempt
            // carries the destination proof (slice-1 convention).
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|transfer| matches!(
                &transfer.target.kind,
                crate::world_report::TransferKind::Window(w) if w.0 == "win-a"
            )),
        "harness must retain the same-window flight"
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding survives the send");
    assert!(!binding.spent);
    assert_eq!(binding.target.revision, rev);
    let (value, authority, seq) = target_row(&sent, "win-a").expect("entry target");
    assert!(value);
    assert!(
        !matches!(authority, ScopeAuthority::Controlled),
        "pending same-window transfer must never publish Controlled, got {authority:?}"
    );
    assert_eq!(seq, Some(1));
    // Settle the staged flight with the standard raw transfer evidence: the
    // accepted member attempt for `op-2` carries the destination proof
    // (the legacy views echo has no v4 slot). The same unspent target resumes Controlled.
    let mut arrived = report_full(
        4,
        4,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
        // The legacy views echo has no v4 slot; the member attempt
        // carries the destination proof (slice-1 convention).
        vec![],
        "win-a",
        None,
        None,
    );
    arrived
        .member_attempts
        .push(crate::world_report::MemberAttempt {
            operation_id: "op-2".to_owned(),
            window: WindowId("win-a".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: ring[1].clone(),
            disposition: crate::world_report::FrameSetter::Accepted.into(),
            pre: None,
            post: Some(crate::world_report::WorkspaceRef::Logical {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(ring[1].clone()),
            }),
            attempt_ms: 2,
        });
    let settled = accepted(&mut engine, &arrived);
    assert!(
        !engine
            .world
            .settlement
            .retained
            .iter()
            .any(|transfer| matches!(
                &transfer.target.kind,
                crate::world_report::TransferKind::Window(w) if w.0 == "win-a"
            )),
        "arrival evidence settles the same-window flight"
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding survives arrival");
    assert!(!binding.spent);
    assert_eq!(binding.target.revision, rev);
    let (value, authority, seq) = target_row(&settled, "win-a").expect("entry target");
    assert!(value);
    assert_eq!(authority, ScopeAuthority::Controlled);
    assert_eq!(seq, Some(1));
    // An other-window flight never fences this target.
    let other_sent = accepted(
        &mut engine,
        &report_full(
            5,
            5,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
            // The legacy views echo has no v4 slot; the member attempt
            // carries the destination proof (slice-1 convention).
            vec![],
            "win-b",
            Some(3),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(ring[1].clone()),
                follow: false,
            }),
        ),
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|transfer| matches!(
                &transfer.target.kind,
                crate::world_report::TransferKind::Window(w) if w.0 == "win-b"
            )),
        "send must retain the other-window flight"
    );
    let (value, authority, seq) = target_row(&other_sent, "win-a").expect("entry target");
    assert!(value);
    assert_eq!(authority, ScopeAuthority::Controlled);
    assert_eq!(seq, Some(1));
    let mut other_arrived = report_full(
        6,
        6,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
        // The legacy views echo has no v4 slot; the member attempt
        // carries the destination proof (slice-1 convention).
        vec![],
        "win-b",
        None,
        None,
    );
    other_arrived
        .member_attempts
        .push(crate::world_report::MemberAttempt {
            operation_id: "op-3".to_owned(),
            window: WindowId("win-b".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: ring[1].clone(),
            disposition: crate::world_report::FrameSetter::Accepted.into(),
            pre: None,
            post: Some(crate::world_report::WorkspaceRef::Logical {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(ring[1].clone()),
            }),
            attempt_ms: 2,
        });
    accepted(&mut engine, &other_arrived);
    assert!(
        !engine
            .world
            .settlement
            .retained
            .iter()
            .any(|transfer| matches!(
                &transfer.target.kind,
                crate::world_report::TransferKind::Window(w) if w.0 == "win-b"
            )),
        "arrival evidence settles the other-window flight"
    );
    // A spent target never reauthorizes: drive the binding spent through
    // the real settlement producer (a threw attempt with the exact target
    // revision), then observation keeps the exact sequence un-Controlled.
    let key = (WindowId("win-a".to_owned()), StateProperty::Sticky);
    let mut failed = observe(
        7,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
    );
    failed.state_attempts = vec![crate::world_report::StateAttempt {
        window: WindowId("win-a".to_owned()),
        property: StateProperty::Sticky,
        target: true,
        revision: rev,
        disposition: crate::world_report::FrameSetter::Threw,
        pre: None,
        post: None,
        attempt_ms: 7,
    }];
    accepted(&mut engine, &failed);
    let spent = engine
        .world
        .settlement
        .retained_states
        .get(&key)
        .expect("binding");
    assert!(spent.spent, "producer marks spent");
    let reply = accepted(
        &mut engine,
        &observe(
            8,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
        ),
    );
    let (_, authority, seq) = target_row(&reply, "win-a").expect("target retained");
    assert_eq!(seq, Some(1));
    assert_ne!(authority, ScopeAuthority::Controlled);
}

#[test]
fn native_rule_only_on_saves_true_prior_off_clears_and_lands_by_rule() {
    let mut engine = native_engine();
    set_app_rules(&mut engine, 1, float_rule_leaf());
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    assert!(
        engine
            .world
            .layout
            .is_exception_window_any(&WindowId("win-a".to_owned())),
        "rule floats the window"
    );
    let on_reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    // Approved D3: sticky-on from a rule-only float saves the existing
    // `stickyPrior:true` and captures the live marker.
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&true)
    );
    assert!(rule_only_marker(&engine, "win-a"));
    let save = on_reply.intent_desired.first().expect("one save");
    assert_eq!(
        *save.data.as_ref().expect("bytes"),
        IntentData::new(Some(true), Some(true))
    );
    assert_eq!(binding_value(&engine, "win-a"), Some(true));
    let off_reply = accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    // Producer pre-write clears the slot for rule-only off; runtime
    // holds sticky-float while awaiting proof.
    assert_eq!(binding_value(&engine, "win-a"), Some(false));
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned())),
        Some(&None)
    );
    assert_eq!(off_reply.intent_desired.len(), 1);
    assert_eq!(off_reply.intent_desired[0].data, None);
    assert!(
        rule_only_marker(&engine, "win-a"),
        "marker held while awaiting proof"
    );
    let meta = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding")
        .sticky_meta()
        .expect("meta")
        .clone();
    assert_eq!(meta.requested_save, None);
    assert!(meta.prior_live_rule_only_sticky);
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let reply = accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "still-matching rule keeps it floated");
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(!rule_only_marker(&engine, "win-a"));
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned())),
        "no manual float provenance"
    );
    assert_eq!(reply.intent_desired.len(), 1, "no extra save on followup");
    assert_eq!(reply.intent_desired[0].data, None);
    // Removing the rule afterwards tiles it: nothing manual holds it.
    set_app_rules(&mut engine, 2, RawSettingValue::Array(vec![]));
    accepted(
        &mut engine,
        &observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(false))]),
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(!member.floating, "rule removal tiles it");
}

#[test]
fn native_adopted_rule_only_off_clears_and_lands_by_rule() {
    let mut engine = native_engine();
    set_app_rules(&mut engine, 1, float_rule_leaf());
    // Prove the rule-only float first (raw sticky=false observed): a
    // pin first observed together with an active rule has unknown
    // origin and cannot latch from the current rule alone.
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    assert!(
        engine
            .world
            .layout
            .is_exception_window_any(&WindowId("win-a".to_owned())),
        "observed rule-only float before the pin"
    );
    assert!(
        !rule_only_marker(&engine, "win-a"),
        "no origin latches while the window is openly rule-floated"
    );
    let mut adopted = fact("win-a", "out-a", 0);
    adopted.sticky = Some(true);
    accepted(&mut engine, &observe(2, vec![adopted.clone()]));
    assert!(
        rule_only_marker(&engine, "win-a"),
        "native pin of the already rule-floated window latches the proven origin"
    );
    let off_reply = accepted(
        &mut engine,
        &cmd(3, 1, vec![adopted.clone()], set_sticky("win-a", false)),
    );
    assert_eq!(binding_value(&engine, "win-a"), Some(false));
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned())),
        Some(&None),
        "adopted rule-only off clears the slot at the producer"
    );
    assert_eq!(off_reply.intent_desired.len(), 1);
    assert_eq!(off_reply.intent_desired[0].data, None);
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&true),
        "adopted provenance retained while awaiting proof"
    );
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let reply = accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "still-matching rule keeps it floated");
    assert!(!rule_only_marker(&engine, "win-a"));
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
    assert_eq!(reply.intent_desired.len(), 1);
    assert_eq!(reply.intent_desired[0].data, None);
    set_app_rules(&mut engine, 2, RawSettingValue::Array(vec![]));
    accepted(
        &mut engine,
        &observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(false))]),
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(!member.floating, "rule removal tiles it");
}

#[test]
fn native_rule_only_toggle_float_keeps_tile_authority() {
    let mut engine = native_engine();
    set_app_rules(&mut engine, 1, float_rule_leaf());
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert!(rule_only_marker(&engine, "win-a"));
    let reply = accepted(
        &mut engine,
        &cmd(3, 2, vec![fact("win-a", "out-a", 0)], toggle_float("win-a")),
    );
    let save = reply.intent_desired.first().expect("one save");
    assert_eq!(
        *save.data.as_ref().expect("bytes"),
        IntentData::new(Some(false), None),
        "toggle-float keeps its explicit tile save"
    );
    let meta = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding")
        .sticky_meta()
        .expect("meta")
        .clone();
    assert!(meta.is_toggle_float_clear);
    assert_eq!(
        meta.requested_save,
        Some(IntentData::new(Some(false), None))
    );
    assert!(meta.prior_live_rule_only_sticky);
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(!member.floating, "toggle-float always lands tile");
    assert!(!rule_only_marker(&engine, "win-a"));
    // The explicit tile still beats the matching rule afterwards.
    accepted(
        &mut engine,
        &observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(false))]),
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(!member.floating, "explicit tile beats rule");
}

#[test]
fn native_rule_only_off_refused_keeps_marker_and_prior_then_retry_lands() {
    let mut engine = native_engine();
    set_app_rules(&mut engine, 1, float_rule_leaf());
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let prior = IntentData::new(Some(true), Some(true));
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned())),
        Some(&None)
    );
    let rev = binding_rev(&engine, "win-a");
    let reply = accepted(
        &mut engine,
        &refused_proof(
            4,
            vec![sticky_fact("win-a", "out-a", 0, Some(true))],
            "win-a",
            false,
            rev,
            true,
        ),
    );
    assert_eq!(
        reply.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: Some(prior.clone()),
        }],
        "rollback restores the exact prior record"
    );
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&true),
        "off refusal keeps prior sticky"
    );
    assert!(
        rule_only_marker(&engine, "win-a"),
        "off refusal keeps the live marker"
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "sticky runtime preserved");
    // A fresh off command re-runs the rule-only lane and lands by rule.
    accepted(
        &mut engine,
        &cmd(
            5,
            3,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned())),
        Some(&None)
    );
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(6, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "retry lands floated by the rule");
    assert!(!rule_only_marker(&engine, "win-a"));
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
}

#[test]
fn native_rule_only_on_refused_drops_marker_and_keeps_rule_float() {
    let mut engine = native_engine();
    set_app_rules(&mut engine, 1, float_rule_leaf());
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert!(rule_only_marker(&engine, "win-a"));
    let rev = binding_rev(&engine, "win-a");
    let reply = accepted(
        &mut engine,
        &refused_proof(
            3,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            true,
            rev,
            false,
        ),
    );
    assert_eq!(
        reply.intent_desired,
        vec![IntentDesire {
            win: WindowId("win-a".to_owned()),
            data: None,
        }],
        "no prior means null-clear rollback"
    );
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        !rule_only_marker(&engine, "win-a"),
        "on refusal drops the inserted marker"
    );
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "prior rule float preserved");
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
}

#[test]
fn native_host_pinned_rule_added_while_pinned_keeps_ordinary_adopted_float() {
    // Production report: the host pins the window before any app rule
    // exists, so its float origin is the pin itself. A Float rule added
    // while it stays pinned cannot retroactively invent a rule-only
    // origin: unsticking after the rule is removed again saves and
    // lands exactly like an ordinary adopted float.
    let mut engine = native_engine();
    let mut adopted = fact("win-a", "out-a", 0);
    adopted.sticky = Some(true);
    accepted(&mut engine, &bootstrap(vec![adopted.clone()]));
    assert!(
        !rule_only_marker(&engine, "win-a"),
        "first observation is host-pinned with no rule: origin stays unknown"
    );
    set_app_rules(&mut engine, 1, float_rule_leaf());
    accepted(&mut engine, &observe(2, vec![adopted.clone()]));
    assert!(
        !rule_only_marker(&engine, "win-a"),
        "a rule added while pinned cannot invent rule-only origin"
    );
    set_app_rules(&mut engine, 2, RawSettingValue::Array(vec![]));
    let off_reply = accepted(
        &mut engine,
        &cmd(3, 1, vec![adopted.clone()], set_sticky("win-a", false)),
    );
    assert_eq!(binding_value(&engine, "win-a"), Some(false));
    assert_eq!(off_reply.intent_desired.len(), 1);
    assert_eq!(
        off_reply.intent_desired[0].data,
        Some(IntentData::new(Some(true), None)),
        "ordinary adopted float save, not a rule-only clear"
    );
    let meta = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding")
        .sticky_meta()
        .expect("meta")
        .clone();
    assert_eq!(meta.requested_save, Some(IntentData::new(Some(true), None)));
    assert!(!meta.prior_live_rule_only_sticky);
    assert!(!rule_only_marker(&engine, "win-a"));
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&true),
        "adopted provenance retained while awaiting proof"
    );
    let (value, authority, seq) = target_row(&off_reply, "win-a").expect("sticky target");
    assert_eq!((value, seq), (false, Some(1)));
    assert_eq!(authority, ScopeAuthority::Controlled);
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(4, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    // Keep the float origin visible: transient float fact still classifies float.
    proof.windows[0].transient = Some(true);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "ordinary adopted off lands float");
    assert!(
        engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned())),
        "ordinary adopted float provenance"
    );
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(!rule_only_marker(&engine, "win-a"));

    // Same-report variant: no observation intervenes between adding
    // the rule and the unstick command, so the producer must not judge
    // the first post-rule classification as a proven rule-only origin.
    let mut engine = native_engine();
    let mut adopted = fact("win-a", "out-a", 0);
    adopted.sticky = Some(true);
    accepted(&mut engine, &bootstrap(vec![adopted.clone()]));
    set_app_rules(&mut engine, 1, float_rule_leaf());
    let off_reply = accepted(
        &mut engine,
        &cmd(2, 1, vec![adopted.clone()], set_sticky("win-a", false)),
    );
    assert_eq!(off_reply.intent_desired.len(), 1);
    assert_eq!(
        off_reply.intent_desired[0].data,
        Some(IntentData::new(Some(true), None)),
        "producer shortcut must not clear an adopted float"
    );
    let meta = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding")
        .sticky_meta()
        .expect("meta")
        .clone();
    assert_eq!(meta.requested_save, Some(IntentData::new(Some(true), None)));
    assert!(!meta.prior_live_rule_only_sticky);
    assert!(!rule_only_marker(&engine, "win-a"));
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(3, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    accepted(&mut engine, &proof);
    let member = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-a".to_owned()))
        .expect("member");
    assert!(member.floating, "same-report variant lands ordinary float");
    assert!(
        engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
    assert!(!rule_only_marker(&engine, "win-a"));
}

#[test]
fn native_rule_only_pin_rule_removed_while_pinned_keeps_exception_then_tiles_on_unstick() {
    // Production report: a Float rule floats the window openly (raw
    // sticky=false is observed first), the host then pins it, and only
    // then is the rule removed. The pin keeps the window a floating
    // exception - never a tiled leaf behind suppressed frames - while
    // the proven rule-only origin survives, so the later unstick
    // clears the slot and lands by the current rules.
    let mut engine = native_engine();
    set_app_rules(&mut engine, 1, float_rule_leaf());
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let win = WindowId("win-a".to_owned());
    assert!(
        engine.world.layout.is_exception_window_any(&win),
        "rule floats the window before any pin"
    );
    assert!(
        !engine.world.is_tiled_window_any(&win),
        "rule-floated window is no tiled leaf"
    );
    assert!(!rule_only_marker(&engine, "win-a"));
    let mut adopted = fact("win-a", "out-a", 0);
    adopted.sticky = Some(true);
    accepted(&mut engine, &observe(2, vec![adopted.clone()]));
    assert!(
        rule_only_marker(&engine, "win-a"),
        "pin of an already rule-floated window latches the proven origin"
    );
    assert!(engine.world.layout.is_exception_window_any(&win));
    set_app_rules(&mut engine, 2, RawSettingValue::Array(vec![]));
    let reply = accepted(&mut engine, &observe(3, vec![adopted.clone()]));
    assert!(
        engine.world.layout.is_exception_window_any(&win),
        "rule removal while pinned keeps the exception"
    );
    assert!(
        !engine.world.is_tiled_window_any(&win),
        "no tiled leaf behind suppressed frames"
    );
    assert!(
        desire(&reply, "win-a").floating,
        "reply publishes the pinned window as a floating exception"
    );
    assert!(
        rule_only_marker(&engine, "win-a"),
        "latched origin survives rule removal while pinned"
    );
    let off_reply = accepted(
        &mut engine,
        &cmd(4, 1, vec![adopted.clone()], set_sticky("win-a", false)),
    );
    assert_eq!(binding_value(&engine, "win-a"), Some(false));
    assert_eq!(
        engine.world.intent.intent_desired.get(&win),
        Some(&None),
        "rule-only off clears the slot at the producer"
    );
    assert_eq!(off_reply.intent_desired.len(), 1);
    assert_eq!(off_reply.intent_desired[0].data, None);
    let (value, authority, seq) = target_row(&off_reply, "win-a").expect("sticky target");
    assert_eq!((value, seq), (false, Some(1)));
    assert_eq!(authority, ScopeAuthority::Controlled);
    assert!(
        rule_only_marker(&engine, "win-a"),
        "marker held while awaiting proof"
    );
    let rev = binding_rev(&engine, "win-a");
    let mut proof = observe(5, vec![sticky_fact("win-a", "out-a", 0, Some(false))]);
    proof.state_attempts = vec![sticky_attempt(
        "win-a",
        false,
        rev,
        FrameSetter::Accepted,
        Some(true),
        Some(false),
    )];
    let reply = accepted(&mut engine, &proof);
    let member = engine.world.workspace.members.get(&win).expect("member");
    assert!(
        !member.floating,
        "rule removed: unstick lands by current rules (tile)"
    );
    assert!(
        engine.world.is_tiled_window_any(&win),
        "unstick with proof lands a tiled leaf"
    );
    assert!(!engine.world.layout.is_exception_window_any(&win));
    assert!(!engine.world.intent.restored_sticky.contains_key(&win));
    assert!(!rule_only_marker(&engine, "win-a"));
    assert!(
        !engine.world.intent.restored_floats.contains(&win),
        "no manual float provenance"
    );
    assert_eq!(reply.intent_desired.len(), 1, "no extra save on followup");
    assert_eq!(reply.intent_desired[0].data, None);
}
