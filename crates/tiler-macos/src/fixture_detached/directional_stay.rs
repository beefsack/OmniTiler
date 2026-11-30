//! Signed fullscreen regression for directional focus without a neighbor.
//! The detached controller owns setup, the EOF write audit, and restoration.

use core_graphics::display::CGDisplay;
use serde_json::{Value, json};
use tiler_core::directional::{Direction, OutputId};
use tiler_core::output_selection::{OutputEntry, unique_reciprocal_adjacency};

use super::measure::MeasureRun;
use super::native::{bracket_focus, cg_bounds, read_member};
use crate::fixture_shared::{
    JoinedDisplays, await_complete_segment, complete_span, field_value, join_two_displays,
    read_stderr, scan_writes,
};

pub(super) fn require_no_vertical_neighbor(displays: &JoinedDisplays) -> Result<(), String> {
    let entry = |display: &crate::fixture_shared::JoinedDisplay| {
        Some(OutputEntry {
            id: OutputId(crate::topology::output_key(display.cg_id)),
            rect: display.bounds.to_rect()?,
        })
    };
    let entries = [entry(&displays.main), entry(&displays.non_main)];
    let [Some(main), Some(other)] = entries else {
        return Err("directional stay requires two readable display rectangles".to_owned());
    };
    let source = main.id.clone();
    let adjacency = unique_reciprocal_adjacency(&[main, other])
        .map_err(|_| "directional stay could not attest adjacency".to_owned())?;
    if [Direction::Up, Direction::Down]
        .into_iter()
        .any(|direction| adjacency.contains_key(&(source.clone(), direction)))
    {
        return Err("directional stay requires no adjacent display above or below main".to_owned());
    }
    Ok(())
}

/// Verify one chord's complete stay evidence over `span`.
///
/// The focus token alone is insufficient: a refused command still reports an
/// `Accepted` reply with the `focus-accepted` transport token. The positive
/// discriminator is the joined `omnitiler:command-refused` record. A
/// fullscreen *float* at a vertical boundary retains with `NoEffect` and
/// emits no refusal record (`tiler-core` `world_operations`), while the
/// fixture's tiled fullscreen member takes the local focus plan and refuses
/// `unchanged` (`world_layout::local_focus`). Requiring exactly that refusal
/// pins the tiled stay the fixture stages instead of accepting an
/// observationally identical no-op.
fn focus_reply(span: &str, subject: &str, direction: Direction) -> Result<Option<u64>, String> {
    let mut core = span.lines().filter(|line| {
        field_value(line, "kind") == Some("timing-core")
            && field_value(line, "outcome") == Some("focus-step")
    });
    let Some(trace) = core.next().and_then(|line| field_value(line, "ref")) else {
        return Ok(None);
    };
    if core.next().is_some() {
        return Err("a stay chord ran more than one core focus step".to_owned());
    }
    let mut joins = span.lines().filter(|line| {
        line.starts_with("tiler-diag stage=close-report ")
            && field_value(line, "trace") == Some(trace)
    });
    let Some(join) = joins.next() else {
        return Ok(None);
    };
    if joins.next().is_some() {
        return Err("a stay chord emitted more than one close report".to_owned());
    }
    let (Some(dispatch), Some(req), Some(obs)) = (
        field_value(join, "dispatch"),
        field_value(join, "req"),
        field_value(join, "obs"),
    ) else {
        return Err("a stay chord has an incomplete core report join".to_owned());
    };
    let mut reports = span.lines().filter(|line| {
        line.starts_with("tiler-diag stage=report ")
            && field_value(line, "dispatch") == Some(dispatch)
            && field_value(line, "req") == Some(req)
            && field_value(line, "obs") == Some(obs)
    });
    let Some(observed) = reports.next() else {
        return Ok(None);
    };
    if reports.next().is_some() {
        return Err("a stay chord emitted more than one core report".to_owned());
    }
    if field_value(observed, "known") != Some("1")
        || field_value(observed, "foreground") != Some(subject)
    {
        return Err("core did not observe the exact fullscreen focus subject".to_owned());
    }
    // Exactly one focus-route record for this dispatch, and it must be the
    // positive no-request envelope. Any other matching route published a
    // request, which a stay must never do.
    let mut routes = span.lines().filter(|line| {
        line.starts_with("tiler-diag stage=focus ") && field_value(line, "report") == Some(dispatch)
    });
    let Some(route) = routes.next() else {
        return Ok(None);
    };
    if routes.next().is_some() {
        return Err("a stay chord emitted more than one focus route record".to_owned());
    }
    if field_value(route, "outcome") != Some("envelope-absent") {
        return Err("a stay chord published a focus request".to_owned());
    }
    // The tiled local-focus refusal, joined to the same report by the request
    // and observation sequences. `internal` is the discriminator because the
    // wire token for `unchanged` parses as the operation-refused default.
    let mut refusals = span.lines().filter(|line| {
        line.starts_with("omnitiler:command-refused ")
            && field_value(line, "reqseq") == Some(req)
            && field_value(line, "obsseq") == Some(obs)
    });
    let Some(refusal) = refusals.next() else {
        return Ok(None);
    };
    if refusals.next().is_some() {
        return Err("a stay chord emitted more than one joined command refusal".to_owned());
    }
    if field_value(refusal, "op") != Some("focus-directional")
        || field_value(refusal, "subject") != Some(subject)
        || field_value(refusal, "dir") != Some(direction.as_wire_str())
        || field_value(refusal, "internal") != Some("unchanged")
    {
        return Err("the joined command refusal was not the expected tiled stay".to_owned());
    }
    let mut replies = span.lines().filter(|line| {
        field_value(line, "kind") == Some("core-reply")
            && field_value(line, "ref") == Some(dispatch)
    });
    let Some(reply) = replies.next() else {
        return Ok(None);
    };
    if replies.next().is_some() || field_value(reply, "outcome") != Some("focus-accepted") {
        return Err("the joined core focus reply was not accepted exactly once".to_owned());
    }
    dispatch
        .parse()
        .map(Some)
        .map_err(|_| "the joined core reply has a non-decimal dispatch id".to_owned())
}

pub(super) fn measure_stay(run: &mut MeasureRun<'_, '_>, report: &mut Value) -> Result<(), String> {
    let (caller, wid) = &run.setup.w0;
    let subject = crate::runtime_types::window_id(run.pid, *wid);
    let readback = || {
        let rows = crate::ffi::sls_display_rows()?;
        let screens = crate::ffi::ns_display_snapshot()?;
        let displays = join_two_displays(
            &rows,
            &screens,
            crate::ffi::ns_separate_spaces(),
            CGDisplay::main().id,
        )?;
        if displays != run.setup.join {
            return Err("display join changed during the stay leg".to_owned());
        }
        let focus = bracket_focus(run.setup, run.pid, *wid, run.sid, Some(run.sid), false)?;
        let member = read_member(&run.setup.retained)?;
        if member.wid != *wid || !member.fullscreen || !member.valid() {
            return Err("stay leg lost the exact fullscreen AX member".to_owned());
        }
        let bounds = cg_bounds(*wid)?;
        if bounds != run.entry_bounds {
            return Err("stay leg changed fullscreen CG bounds".to_owned());
        }
        Ok(json!({
            "focus": focus,
            "native_membership": [run.sid],
            "cg_bounds": bounds,
        }))
    };
    for (chord, direction) in [("focus-k", Direction::Up), ("focus-j", Direction::Down)] {
        run.phases.mark(&format!("{chord}-start"))?;
        let before = readback()?;
        let raw = read_stderr(run.stderr)?;
        let (audited, start) = complete_span(&raw, run.audit_start)?;
        scan_writes(audited, run.pid, *wid)?;
        run.driver
            .post(caller, *wid, chord, run.modifier)
            .map_err(|(_, error)| format!("{chord} post refused: {error}"))?;
        let (_, end) = await_complete_segment(run.stderr, start, chord, |span| {
            focus_reply(span, &subject, direction).map(|reply| reply.is_some())
        })?;
        let after = readback()?;
        let raw = read_stderr(run.stderr)?;
        let (span, final_end) = complete_span(&raw, start)?;
        let dispatch = focus_reply(span, &subject, direction)?
            .filter(|_| final_end >= end)
            .ok_or_else(|| format!("{chord} lost its settled stay evidence"))?;
        let legs = report["legs"]
            .as_array_mut()
            .ok_or("missing stay leg array")?;
        legs.push(json!({
            "chord": chord, "direction": direction.as_wire_str(),
            "core_reply": "focus-accepted", "focus_requests": 0,
            "focus_outcome": "envelope-absent", "refusal": "unchanged",
            "dispatch": dispatch,
            "span_start": start, "span_end": final_end, "before": before, "after": after,
            "fullscreen": true, "surface": run.sid, "cg_bounds_unchanged": true,
        }));
        run.phases.mark(&format!("{chord}-end"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::focus_reply;
    use tiler_core::directional::Direction;

    // Exact production line shapes (`diag_cause` and `world_diagnostics`):
    // report/observation join, the one no-request envelope, the tiled
    // `unchanged` refusal, and the accepted transport reply. `unchanged` is
    // not a `CommandRejectKind`, so the refusal renders
    // `wire=operation-refused`; `internal=` is the discriminator.
    const CLOSE: &str = "tiler-diag stage=close-report stamp_us=100 dispatch=42 obs=7 req=56 trace=19 pid=12 gen=1\n";
    const OBSERVED: &str = "tiler-diag stage=report stamp_us=110 dispatch=42 obs=7 req=56 known=1 foreground=12_98 inventory_complete=1 gap=0\n";
    const ABSENCE: &str = "tiler-diag stage=focus stamp_us=120 id=unavailable cause=positive-close target=unavailable observed=- known=0 report=42 outcome=envelope-absent provenance=retained\n";
    const REFUSAL: &str = "omnitiler:command-refused req=req-56 reqseq=56 obsseq=7 cmdseq=8 op=focus-directional subject=12_98 dir=up internal=unchanged wire=operation-refused focused=12_98\n";
    const TRACE: &str = "tiler-log seq=40 t=100ms pid=12 gen=1 ref=19 kind=timing-core outcome=focus-step count=0\n";
    const REPLY: &str = "tiler-log seq=42 t=130ms pid=12 gen=1 ref=42 kind=core-reply outcome=focus-accepted count=0\n";

    fn stay(absence: &str, refusal: &str) -> Result<Option<u64>, String> {
        let span = format!("{CLOSE}{OBSERVED}{refusal}{absence}{TRACE}{REPLY}");
        focus_reply(&span, "12_98", Direction::Up)
    }

    #[test]
    fn stay_requires_tiled_absence_and_refusal() {
        assert_eq!(stay(ABSENCE, REFUSAL), Ok(Some(42)));
        // A fullscreen float retains with `NoEffect` and emits no refusal.
        assert_eq!(stay(ABSENCE, ""), Ok(None));
        // Both halves are required; each alone leaves the stay unproven.
        assert_eq!(stay("", REFUSAL), Ok(None));
    }

    #[test]
    fn stay_rejects_a_published_focus_request() {
        let request = ABSENCE.replace("envelope-absent", "already-satisfied");
        assert!(stay(&request, REFUSAL).is_err());
        assert!(stay(&request, "").is_err());
        assert!(stay(&format!("{ABSENCE}{ABSENCE}"), REFUSAL).is_err());
    }

    #[test]
    fn stay_rejects_wrong_direction_subject_or_refusal() {
        assert!(stay(ABSENCE, &REFUSAL.replace("dir=up", "dir=down")).is_err());
        assert!(
            stay(
                ABSENCE,
                &REFUSAL.replace("internal=unchanged", "internal=scope-held")
            )
            .is_err()
        );
        assert!(
            stay(
                ABSENCE,
                &REFUSAL.replace("internal=unchanged", "internal=operation-refused")
            )
            .is_err()
        );
        assert!(
            stay(
                ABSENCE,
                &REFUSAL.replace("op=focus-directional", "op=move-directional")
            )
            .is_err()
        );
        assert!(stay(ABSENCE, &REFUSAL.replace("subject=12_98", "subject=12_99")).is_err());
    }

    #[test]
    fn stay_rejects_missing_or_foreign_evidence() {
        // A refusal for another observation/request cannot join this report.
        assert_eq!(
            stay(ABSENCE, &REFUSAL.replace("obsseq=7", "obsseq=8")),
            Ok(None)
        );
        assert_eq!(
            stay(ABSENCE, &REFUSAL.replace("reqseq=56", "reqseq=57")),
            Ok(None)
        );
        assert_eq!(
            focus_reply(
                &format!("{CLOSE}{REFUSAL}{ABSENCE}{TRACE}{REPLY}"),
                "12_98",
                Direction::Up
            ),
            Ok(None)
        );
        assert_eq!(
            focus_reply(
                &format!("{CLOSE}{OBSERVED}{REFUSAL}{TRACE}{REPLY}"),
                "12_98",
                Direction::Up
            ),
            Ok(None)
        );
        assert_eq!(
            focus_reply(
                &format!("{CLOSE}{OBSERVED}{REFUSAL}{ABSENCE}{TRACE}"),
                "12_98",
                Direction::Up
            ),
            Ok(None)
        );
        assert_eq!(
            focus_reply(
                &format!("{OBSERVED}{REFUSAL}{ABSENCE}{TRACE}{REPLY}"),
                "12_98",
                Direction::Up
            ),
            Ok(None)
        );
        // A different observed/expected subject or direction is the wrong
        // command, not a missing record.
        assert!(
            focus_reply(
                &format!("{CLOSE}{OBSERVED}{REFUSAL}{ABSENCE}{TRACE}{REPLY}"),
                "12_99",
                Direction::Up
            )
            .is_err()
        );
        assert!(
            focus_reply(
                &format!("{CLOSE}{OBSERVED}{REFUSAL}{ABSENCE}{TRACE}{REPLY}"),
                "12_98",
                Direction::Down
            )
            .is_err()
        );
    }

    #[test]
    fn stay_rejects_duplicate_or_unaccepted_transport() {
        assert!(stay(ABSENCE, &format!("{REFUSAL}{REFUSAL}")).is_err());
        assert!(
            focus_reply(
                &format!("{CLOSE}{CLOSE}{OBSERVED}{REFUSAL}{ABSENCE}{TRACE}{REPLY}"),
                "12_98",
                Direction::Up
            )
            .is_err()
        );
        let consumed = format!(
            "{CLOSE}{OBSERVED}{REFUSAL}{ABSENCE}{TRACE}{}",
            REPLY.replace("focus-accepted", "focus-consumed")
        );
        assert!(focus_reply(&consumed, "12_98", Direction::Up).is_err());
        let duplicated = format!("{CLOSE}{OBSERVED}{REFUSAL}{ABSENCE}{TRACE}{REPLY}{REPLY}");
        assert!(focus_reply(&duplicated, "12_98", Direction::Up).is_err());
    }
}
