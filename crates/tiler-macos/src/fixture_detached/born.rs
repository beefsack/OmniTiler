#![forbid(unsafe_code)]

//! Born-fullscreen detached fixture (D3.1): the owned member is native
//! fullscreen BEFORE the product starts, on one display, held slotless
//! (indicator ordinal 0, `detached_current` false), so the render witness
//! is the exact `desktop:0`, never `detached:<home>`. Entry proof is that
//! witness completed with native topology/member readback and the click
//! dispositions — never a homed retained-absence/live-member ground.
//!
//! Selection is altogether physical: after the leg preimage fence and
//! the stderr offset are measured, the fixture prompts on stderr for
//! exactly one real left-click on the expected indicator segment (the
//! Fullscreen Space glyph, or the away Desktop's numbered segment) and
//! waits boundedly for the product's own pointer trace
//! (`event=Some(LeftMouseUp)`, `outcome=submitted`) naming that slot.
//! No synthetic pointer input is ever fired. A wrong-segment or
//! non-submitted click refuses the leg at once; the whole product
//! stderr is rechecked through EOF after lifecycle finish so a double
//! click or any extra pointer event cannot pass. Everything else is
//! sibling code: paired staging, entry wait/readback, the three legs
//! (only the press differs), and lifecycle finish. This arm allows the
//! operator's pointer to move (the other detached arms fence it
//! unchanged).

use std::path::Path;

use core_graphics::display::CGDisplay;
use serde_json::{Value, json};

use crate::config::ProbeModifier;
use crate::ffi;
use crate::fixture_post::{FixtureDriver, LiveTransport};
use crate::input_policy::InputPreset;
use crate::live_leg::{FixtureFullscreenExit, LiveLeg, LiveLegTransport};
use crate::workspace_indicator::{FULLSCREEN_SLOT_GLYPH, FULLSCREEN_SLOT_LABEL};

use super::Prepared;
use super::entry;
use super::lifecycle;
use super::measure::{Leg, MeasureRun, measure_legs_with};
use super::native::*;
use super::oracle::*;
use super::{StagedPair, StagedRow, stage_window_pair, staged_entry_row};
use crate::fixture_shared::*;

/// Bounded wait for the operator's prompted left-click. Three clicks at
/// most (45s) plus staging, entry, and finish fit the product's maximum
/// lifetime, which the CLI gate requires for this arm (`--seconds 120`).
const CLICK_WAIT_MS: u64 = 15_000;

/// The indicator segment one born leg waits for the operator to click,
/// Named by the product's 1-based render position and painted title,
/// distinct from its ordinal (0 for the fullscreen glyph).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ExpectedSlot {
    position: usize,
    title: String,
    numbered: bool,
}

impl ExpectedSlot {
    /// The fullscreen segment at its derived 1-based visible position
    /// (the trace renders `slot.click.position`, the painted row index,
    /// never the ordinal — the glyph row carries ordinal 0).
    fn fullscreen(position: usize) -> Self {
        Self {
            position,
            title: FULLSCREEN_SLOT_GLYPH.to_owned(),
            numbered: false,
        }
    }

    /// The away Desktop segment: painted title is its 1-based ordinal,
    /// at its derived 1-based visible position.
    fn away(away_ordinal: u32, position: usize) -> Self {
        Self {
            position,
            title: away_ordinal.to_string(),
            numbered: true,
        }
    }

    fn prompt(&self) -> String {
        if self.numbered {
            format!(
                "the segment labelled \"{}\" (Desktop {})",
                self.title, self.title
            )
        } else {
            format!("the {FULLSCREEN_SLOT_LABEL} segment ({FULLSCREEN_SLOT_GLYPH} glyph)")
        }
    }
}

/// One parsed product pointer-trace line naming a real left click.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PointerEvent {
    position: usize,
    title: String,
    outcome: String,
}

impl PointerEvent {
    fn matches(&self, expected: &ExpectedSlot) -> bool {
        self.outcome == "submitted"
            && self.position == expected.position
            && (self.title == expected.title
                || (expected.numbered && self.title == format!("{}?", expected.title)))
    }
}

/// Parse one product pointer line strictly. A non-pointer line is
/// `Ok(None)`. Any pointer record (`tiler-macos dev indicator pointer
/// ...`) MUST be a real submitted left click naming a slot
/// (`event=Some(LeftMouseUp)`, `outcome=submitted`,
/// `group_slot_label=Some((group, position, "title"))`): a right/non-
/// submit record, an off-segment click (`group_slot_label=None` /
/// `outcome=no-slot`), or a malformed tuple is a hard refusal, never
/// discarded. The outcome is the final field and the slot tuple is
/// read structurally, never by whitespace splitting (the
/// global/window fields contain spaces).
fn parse_pointer_line(line: &str) -> Result<Option<PointerEvent>, String> {
    let Some(rest) = line.strip_prefix("tiler-macos dev indicator pointer ") else {
        return Ok(None);
    };
    let refuse = |why: &str| {
        Err(format!(
            "physical pointer witness: pointer record is not a submitted left click ({why})"
        ))
    };
    if !rest.contains("event=Some(LeftMouseUp)") {
        return refuse("not a left-button release");
    }
    let Some(outcome) = rest.rsplit("outcome=").next() else {
        return refuse("outcome missing");
    };
    if outcome.trim() != "submitted" {
        return refuse("outcome not submitted");
    }
    let Some(slot) = rest.split("group_slot_label=Some((").nth(1) else {
        return refuse("no slot");
    };
    let Some(inner) = slot.split("))").next() else {
        return refuse("slot truncated");
    };
    let mut fields = inner.splitn(3, ", ");
    let parsed = (|| -> Option<(usize, String)> {
        let _group: usize = fields.next()?.trim().parse().ok()?;
        let position: usize = fields.next()?.trim().parse().ok()?;
        let title = fields.next()?.trim().trim_matches('"').to_owned();
        Some((position, title))
    })();
    match parsed {
        Some((position, title)) => Ok(Some(PointerEvent {
            position,
            title,
            outcome: "submitted".to_owned(),
        })),
        None => refuse("slot unparseable"),
    }
}

/// Through-EOF recheck: every pointer record in the complete product
/// stderr must strict-parse (see [`parse_pointer_line`]) to one of the
/// expected submitted left-clicks, in leg order, with nothing else —
/// a double click, a stray off-segment or non-submit record, or a
/// wrong segment anywhere in the file refuses.
fn verify_pointer_events(raw: &str, expected: &[ExpectedSlot]) -> Result<(), String> {
    let mut events = Vec::new();
    for line in complete_lines(raw) {
        if let Some(event) = parse_pointer_line(line)? {
            events.push(event);
        }
    }
    if events.len() != expected.len() {
        return Err(format!(
            "physical pointer witness: {} left-click event(s) in product stderr, want exactly {} prompted click(s)",
            events.len(),
            expected.len()
        ));
    }
    for (index, (event, want)) in events.iter().zip(expected).enumerate() {
        if !event.matches(want) {
            return Err(format!(
                "physical pointer witness: click {} names position {} title {:?} outcome {} (want {} submitted)",
                index + 1,
                event.position,
                event.title,
                event.outcome,
                want.prompt(),
            ));
        }
    }
    Ok(())
}

/// One prepared born lifetime: the shared detached `Prepared` (single
/// display joined as both sides, no trailing staging) plus the native
/// fullscreen surface proved before the product existed.
pub(crate) struct BornPrepared {
    inner: Prepared,
    surface: u64,
    fixture_pid: u32,
}

impl BornPrepared {
    pub(crate) fn owned_sids(&self) -> Vec<u64> {
        self.inner.owned_sids()
    }

    pub(crate) const fn starting_sid(&self) -> u64 {
        self.inner.starting_sid()
    }

    pub(crate) fn select_chord(&self) -> String {
        self.inner.select_chord()
    }

    /// The exact detached registration published before product launch.
    pub(crate) fn registration(&self) -> crate::fixture_gate::FixtureDetachedRegistration {
        crate::fixture_gate::FixtureDetachedRegistration {
            surface: self.surface,
            member: self.inner.w0.1,
            pid: self.fixture_pid,
            output: crate::topology::output_key(self.inner.pin.cg_id),
        }
    }
}

/// Stage the born lifetime on the sole display: prove the return route,
/// append home/away, place the shared window pair, then put w0 into
/// native fullscreen through the shared entry wait — all before any
/// product process exists.
pub(crate) fn prepare_born(
    leg: &mut LiveLeg<LiveLegTransport>,
    pid: u32,
    socket: &str,
    nonce: &str,
    announcement: &str,
    signer: &str,
) -> Result<BornPrepared, (i32, String)> {
    let fail =
        |stage: &str, error: String| (1, format!("detached-born-fullscreen {stage}: {error}"));
    let rows = ffi::sls_display_rows().map_err(|e| fail("join", e))?;
    let screens = ffi::ns_display_snapshot().map_err(|e| fail("join", e))?;
    let single =
        join_one_display(&rows, &screens, CGDisplay::main().id).map_err(|e| fail("join", e))?;
    let pin = DisplayPin::from_joined(&single);
    leg.prove_return_on(pin.row).map_err(|(code, error)| {
        (
            code,
            format!("detached-born-fullscreen return probe: {error}"),
        )
    })?;
    let start = snapshot().map_err(|e| fail("start", e))?;
    let start_row = start
        .displays
        .get(pin.row)
        .ok_or_else(|| fail("start", "sole display absent".to_owned()))?;
    let starting = start_row
        .current
        .ok_or_else(|| fail("start", "starting current unreadable".to_owned()))?;
    if start_row.spaces.first() != Some(&starting) {
        return Err(fail(
            "start",
            "starting current is not Desktop 1; born cleanup proves Desktop 1 restoration"
                .to_owned(),
        ));
    }
    if start_row.spaces.len() + 2 > 9 {
        return Err(fail(
            "start",
            format!(
                "{} user Desktops leave no room for the owned Desktops",
                start_row.spaces.len()
            ),
        ));
    }
    let home = create_owned(leg, pin.row, &start_row.spaces).map_err(|e| fail("home", e))?;
    let away = create_owned(
        leg,
        pin.row,
        &snapshot().map_err(|e| fail("away", e))?.displays[pin.row].spaces,
    )
    .map_err(|e| fail("away", e))?;
    let admission = leg.admit(pid, None).map_err(|(_, e)| fail("driver", e))?;
    let driver = FixtureDriver::bind(&LiveTransport, announcement, nonce, signer, admission)
        .map_err(|e| fail("driver", e.1))?;
    let StagedPair {
        w0,
        w1,
        w1_retained,
    } = stage_window_pair(
        leg, pid, socket, nonce, &driver, &single, &single, &pin, home, away, starting,
    )
    .map_err(|(stage, error)| fail(stage, error))?;
    let StagedRow {
        pre_entry,
        entry_row,
        home_ordinal,
        away_ordinal,
    } = staged_entry_row(&pin, &start_row.spaces, &[home, away])
        .map_err(|(stage, error)| fail(stage, error))?;
    let retained = retain_element(pid, w0.1).map_err(|e| fail("retain", e))?;
    if read_member(&retained)
        .map_err(|e| fail("retain", e))?
        .fullscreen
    {
        return Err(fail(
            "retain",
            "subject is already fullscreen while home".to_owned(),
        ));
    }
    let prepared = Prepared {
        role: crate::fixture_leg::DetachedDisplayRole::Main,
        focus_stay: false,
        join: JoinedDisplays {
            main: single.clone(),
            non_main: single,
        },
        other_pin: pin.clone(),
        pin,
        home,
        away,
        home_ordinal,
        away_ordinal,
        w0,
        w1,
        retained,
        w1_retained,
        entry_row,
        other: pre_entry.clone(),
        starting,
        trail: None,
    };
    // Stage born fullscreen BEFORE the product exists, through the shared
    // entry wait (which notes the fixture fullscreen surface itself).
    check_interrupted().map_err(|e| fail("born-stage", e))?;
    leg.note_fullscreen_entry_requested();
    if let Err(error) = driver.set_probe_fullscreen(&prepared.w0, true) {
        let note = format!("born fullscreen staging request refused ({error})");
        leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(note.clone()));
        return Err(fail("born-stage", note));
    }
    let surface = match entry::await_entry(leg, pid, &prepared, &pre_entry) {
        Ok(surface) => surface,
        Err(error) => {
            let note = format!("born fullscreen staging: {error}");
            leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Unsafe(note.clone()));
            return Err(fail("born-stage", note));
        }
    };
    Ok(BornPrepared {
        inner: prepared,
        surface,
        fixture_pid: pid,
    })
}

/// The born press for one measured leg: measure the preimage fence and
/// stderr offset, prompt on stderr for exactly one real left-click on
/// the expected segment, and wait boundedly for the product's own
/// submitted pointer trace naming that slot. The correlated native and
/// zero-dispatch oracle in `measure_leg_with` then runs unchanged.
#[cfg(target_os = "macos")]
fn press_leg_user(
    setup: &Prepared,
    sid: u64,
    stderr: &Path,
    leg: &Leg,
    prompted: &mut Vec<ExpectedSlot>,
) -> Result<Value, String> {
    // Preimage measured before the prompt: the exact leg-source fence,
    // the expected slot derived from the newest completed one-group
    // render (pinned output, phase current, target visible and
    // selectable — its visible index + 1 is the trace's 1-based
    // position, never the ordinal), and the stderr offset the one
    // fresh event must appear after. The prompt itself is one
    // unbuffered stderr line; the fixture posts no pointer input, and a
    // timeout fails the leg into the always-run lifecycle finish
    // cleanup.
    check_topology(setup, &snapshot()?, leg.source, Some(sid))?;
    check_interrupted()?;
    let (target_ordinal, current_ordinal) = match leg.kind {
        LegKind::Away => (setup.away_ordinal, 0),
        LegKind::Redundant => (0, 0),
        LegKind::Return => (0, setup.away_ordinal),
    };
    let raw = read_stderr(stderr)?;
    let record = latest_indicator_record(&raw)?
        .ok_or_else(|| "born press: no completed indicator render before the prompt".to_owned())?;
    let IndicatorRecord::Render { groups } = record else {
        return Err("born press: newest indicator record is hidden".to_owned());
    };
    let [group] = groups.as_slice() else {
        return Err("born press: newest render is not one-group".to_owned());
    };
    if group.output != crate::topology::output_key(setup.pin.cg_id)
        || group.kind != "desktop"
        || group.current != current_ordinal
    {
        return Err(format!(
            "born press: newest render is not the pinned desktop current {current_ordinal} for this leg"
        ));
    }
    let position = group
        .visible
        .iter()
        .position(|ordinal| *ordinal == target_ordinal)
        .ok_or_else(|| {
            format!("born press: target ordinal {target_ordinal} absent from the visible order")
        })?
        + 1;
    if !group.selectable.contains(&target_ordinal) {
        return Err(format!(
            "born press: target ordinal {target_ordinal} is not selectable in the newest render"
        ));
    }
    let want = match leg.kind {
        LegKind::Away => ExpectedSlot::away(setup.away_ordinal, position),
        LegKind::Redundant | LegKind::Return => ExpectedSlot::fullscreen(position),
    };
    let offset = complete_len(&raw);
    eprintln!(
        "fixture-leg detached-born-fullscreen: click {} in the menu-bar indicator now (exactly one left-click)",
        want.prompt()
    );
    check_interrupted()?;
    let event = wait("operator pointer click", CLICK_WAIT_MS, || {
        let raw = match read_stderr(stderr) {
            Ok(raw) => raw,
            Err(error) => return Ok(Probe::Transient(error)),
        };
        let (span, _) = complete_span(&raw, offset)?;
        for line in complete_lines(span) {
            if let Some(event) = parse_pointer_line(line)? {
                return if event.matches(&want) {
                    Ok(Probe::Ready(event))
                } else {
                    Err(format!(
                        "physical pointer witness: click names position {} title {:?} outcome {} (want {} submitted); refusing",
                        event.position,
                        event.title,
                        event.outcome,
                        want.prompt()
                    ))
                };
            }
        }
        Ok(Probe::Pending)
    })?;
    let evidence = json!({
        "route": "physical-pointer",
        "slot": want.prompt(),
        "pointer_events": 1,
        "outcome": event.outcome,
    });
    prompted.push(want);
    Ok(evidence)
}

/// Measure one born lifetime on the shared sibling sequence: the born
/// entry proof ([`entry::measure_born`]), the shared three legs with the
/// operator-click press, and the shared lifecycle finish (whose
/// starting-current proof is the Desktop 1 restoration, since prepare
/// fences starting == Desktop 1; owned-Space removal and receipt
/// clearing ride the leg teardown envelope).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_born(
    leg: &mut LiveLeg<LiveLegTransport>,
    driver: &FixtureDriver<'_, LiveTransport>,
    pid: u32,
    setup: &BornPrepared,
    product_dir: &Path,
    modifier: ProbeModifier,
    preset: InputPreset,
) -> Result<Value, (i32, String)> {
    let inner = &setup.inner;
    let surface = setup.surface;
    let stderr = product_dir.join("stderr.log");
    let mut phases = Phases::start();
    let output = crate::topology::output_key(inner.pin.cg_id);
    let mut report = json!({
        "arm": "detached-born-fullscreen",
        "route": "physical-pointer",
        "witness": "desktop:0",
        "surface": surface,
        "home": inner.home, "away": inner.away,
        "home_ordinal": inner.home_ordinal, "away_ordinal": inner.away_ordinal,
        "starting_sid": inner.starting, "starting_is_desktop1": true,
        "output": output, "readiness_verified": false,
        "entry": Value::Null, "legs": [], "exit": Value::Null, "no_member_writes": Value::Null,
        "windows": {"w0": {"caller": inner.w0.0, "wid": inner.w0.1}, "w1": {"caller": inner.w1.0, "wid": inner.w1.1}},
    });
    let mut offset = 0u64;
    // Per-phase expectations retained at each prompt (positions derived from
    // that phase's newest visible order) for the through-EOF recheck.
    let mut prompted = Vec::with_capacity(3);
    let measured = (|| -> Result<(), String> {
        let proof = entry::measure_born(
            pid,
            inner,
            &stderr,
            preset,
            modifier,
            &mut phases,
            &mut report,
            surface,
        )?;
        let mut run = MeasureRun {
            driver,
            pid,
            setup: inner,
            stderr: &stderr,
            audit_start: 0,
            offset: &mut offset,
            phases: &mut phases,
            modifier,
            sid: proof.surface,
            detached_witness: ("desktop", 0),
            entry_bounds: proof.entry_bounds,
            indicator: &proof.indicator,
            output: &proof.output,
        };
        measure_legs_with(
            &mut run,
            &mut report,
            "physical-pointer:detached".to_owned(),
            "physical-pointer:away".to_owned(),
            &mut |leg| {
                let evidence = press_leg_user(inner, surface, &stderr, leg, &mut prompted)?;
                Ok(Some(evidence))
            },
        )
    })();
    lifecycle::finish(
        leg,
        driver,
        pid,
        inner,
        product_dir,
        &stderr,
        0,
        true,
        Some(surface),
        &mut phases,
        &mut report,
        measured,
    )?;
    // Through-EOF physical witness recheck, after lifecycle finish has
    // stopped the product: exactly the three prompted submitted clicks
    // may exist in the complete stderr — a double click or any extra
    // pointer event anywhere in the file refuses here, with cleanup
    // already complete.
    if prompted.len() != 3 {
        return Err((
            1,
            format!(
                "physical pointer witness: {} prompted click(s) recorded, want exactly 3",
                prompted.len()
            ),
        ));
    }
    let raw = read_stderr(&stderr).map_err(|e| (1, e))?;
    verify_pointer_events(&raw, &prompted).map_err(|e| (1, e))?;
    report["pointer_events"] = json!({"count": 3, "route": "physical-pointer"});
    // Deferred to leg teardown, not claimed here: owned-Desktop removal
    // and receipt clearing happen in the leg teardown envelope after this
    // report; their proof is the teardown receipt_retained:false field.
    report["cleanup"] = json!({
        "desktop1_sid": inner.starting,
        "owned_removal": "deferred-to-leg-teardown",
        "receipt_proof": "teardown-receipt-retained-false",
    });
    report["phases"] = phases.value();
    Ok(report)
}

/// Recover a born surface staged by `prepare_born` when a later pre-run
/// step failed before `run_born` could own its lifecycle finish: retire
/// the surface through the authenticated windowed exit only when product
/// absence is provable (no registered product and the pending launch
/// resolved); otherwise the Unsafe handoff (receipt retained) stands and
/// the caller returns the original launch error unchanged.
pub(crate) fn recover_unlaunched(
    leg: &mut LiveLeg<LiveLegTransport>,
    prepared: &BornPrepared,
    announcement: &str,
    nonce: &str,
    signer: &str,
) -> Result<(), String> {
    let inner = &prepared.inner;
    let surface = prepared.surface;
    if leg.owned_product_record().is_some() {
        return Err("born recovery: product registered; absence unprovable".to_owned());
    }
    match leg.resolve_pending_absence("product") {
        Ok(()) => {}
        Err(error) if error.contains("no pending product launch to resolve") => {}
        Err(error) => return Err(error),
    }
    check_interrupted()?;
    let admission = leg
        .admit(prepared.fixture_pid, Some(&prepared.select_chord()))
        .map_err(|(_, error)| error)?;
    let driver = FixtureDriver::bind(&LiveTransport, announcement, nonce, signer, admission)
        .map_err(|(_, error)| error)?;
    let now = snapshot()?;
    if now.all_sids().contains(&surface) {
        let row = now
            .displays
            .get(inner.pin.row)
            .ok_or_else(|| "born recovery: sole display absent".to_owned())?;
        let w0_on_surface = ffi::sls_spaces_for_window(inner.w0.1)
            .map_err(|error| error.to_string())?
            .as_slice()
            == [surface].as_slice();
        if row.current != Some(surface) || !w0_on_surface {
            return Err(
                "born recovery: surface present but member/current not exact; refusing exit"
                    .to_owned(),
            );
        }
        check_interrupted()?;
        driver.set_probe_fullscreen(&inner.w0, false)?;
    }
    lifecycle::await_windowed_exit(
        leg,
        inner,
        prepared.fixture_pid,
        surface,
        &mut RecoveryGate::new(),
    )?;
    leg.note_fixture_fullscreen_exit(FixtureFullscreenExit::Retired);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer_line(position: usize, title: &str, outcome: &str) -> String {
        format!(
            "tiler-macos dev indicator pointer event=Some(LeftMouseUp) modifiers=0x0 global=(100.0, 900.0) button_and_image_x=Some(42.0) window=Some((7, ((0.0, 0.0), (200.0, 24.0)))) screen=Some(((0.0, 0.0), (1512.0, 982.0))) group_slot_label=Some((1, {position}, \"{title}\")) outcome={outcome}"
        )
    }

    #[test]
    fn pointer_line_parses_only_real_left_clicks() {
        // Real signed tuples: visible order [1,2,3,4,0,5] renders the
        // away Desktop (ordinal 5) at 1-based position 6 and the
        // fullscreen glyph (ordinal 0) at position 5.
        let event = parse_pointer_line(&pointer_line(6, "5", "submitted"))
            .expect("submitted away click parses")
            .expect("pointer record");
        assert_eq!(event.position, 6);
        assert_eq!(event.title, "5");
        assert!(event.matches(&ExpectedSlot::away(5, 6)));
        // The honest Unknown suffix is the away title's only other shape.
        let unknown = parse_pointer_line(&pointer_line(6, "5?", "submitted"))
            .expect("unknown-suffixed away click parses")
            .expect("pointer record");
        assert!(unknown.matches(&ExpectedSlot::away(5, 6)));
        // Fullscreen segment: glyph title at its visible position,
        // never its ordinal 0 and never the away slot.
        let full = parse_pointer_line(&pointer_line(5, "⛶", "submitted"))
            .expect("submitted fullscreen click parses")
            .expect("pointer record");
        assert!(full.matches(&ExpectedSlot::fullscreen(5)));
        assert!(!full.matches(&ExpectedSlot::away(5, 6)));
        assert!(!full.matches(&ExpectedSlot::fullscreen(0)));
        // Strictness: any pointer record that is not a submitted left
        // click naming a slot refuses — menu-request outcome, a
        // non-release event, an off-segment click with no slot.
        assert!(parse_pointer_line(&pointer_line(6, "5", "menu-request")).is_err());
        assert!(parse_pointer_line(
            "tiler-macos dev indicator pointer event=Some(LeftMouseDown) modifiers=0x0 global=(1.0, 2.0) button_and_image_x=None window=None screen=None group_slot_label=None outcome=menu-request",
        )
        .is_err());
        assert!(parse_pointer_line(
            "tiler-macos dev indicator pointer event=Some(RightMouseDown) modifiers=0x0 global=(1.0, 2.0) button_and_image_x=None window=None screen=None group_slot_label=None outcome=menu-request",
        )
        .is_err());
        assert!(parse_pointer_line(
            "tiler-macos dev indicator pointer event=Some(LeftMouseUp) modifiers=0x0 global=(1.0, 2.0) button_and_image_x=None window=None screen=None group_slot_label=None outcome=no-slot",
        )
        .is_err());
        // Non-pointer lines are not records at all.
        assert!(
            parse_pointer_line("tiler-macos dev indicator rows=whatever")
                .is_ok_and(|none| none.is_none())
        );
    }

    #[test]
    fn pointer_witness_refuses_wrong_and_duplicate_clicks() {
        let expected = [
            ExpectedSlot::fullscreen(5),
            ExpectedSlot::away(5, 6),
            ExpectedSlot::fullscreen(5),
        ];
        let good = format!(
            "{}\n",
            [
                pointer_line(5, "⛶", "submitted"),
                pointer_line(6, "5", "submitted"),
                pointer_line(5, "⛶", "submitted"),
            ]
            .join("\n")
        );
        assert!(verify_pointer_events(&good, &expected).is_ok());
        // Wrong segment: the away click lands on the fullscreen glyph
        // (position 5) instead of Desktop 5 (position 6).
        let wrong = format!(
            "{}\n",
            [
                pointer_line(5, "⛶", "submitted"),
                pointer_line(5, "⛶", "submitted"),
                pointer_line(5, "⛶", "submitted"),
            ]
            .join("\n")
        );
        assert!(verify_pointer_events(&wrong, &expected).is_err());
        // Wrong outcome: a slot the product did not dispatch (disabled
        // segment) is not a click witness.
        let disabled = format!(
            "{}\n",
            [
                pointer_line(5, "⛶", "submitted"),
                pointer_line(6, "5", "disabled"),
                pointer_line(5, "⛶", "submitted"),
            ]
            .join("\n")
        );
        assert!(verify_pointer_events(&disabled, &expected).is_err());
        // Duplicate: a double click leaves a fourth left-click event in
        // the file and cannot pass.
        let duplicate = format!("{good}{}\n", pointer_line(5, "⛶", "submitted"));
        assert!(verify_pointer_events(&duplicate, &expected).is_err());
        // Missing: only two of the three prompted clicks arrived.
        let missing = format!(
            "{}\n",
            [
                pointer_line(5, "⛶", "submitted"),
                pointer_line(6, "5", "submitted"),
            ]
            .join("\n")
        );
        assert!(verify_pointer_events(&missing, &expected).is_err());
        // Stray: an off-segment left-click record anywhere in the file
        // (even before the first prompt) refuses through strict parsing.
        let stray = format!(
            "tiler-macos dev indicator pointer event=Some(LeftMouseUp) modifiers=0x0 global=(1.0, 2.0) button_and_image_x=None window=None screen=None group_slot_label=None outcome=no-slot\n{good}"
        );
        assert!(verify_pointer_events(&stray, &expected).is_err());
    }
}
