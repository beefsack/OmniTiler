//! Non-input frame bursts against one signed fixture on owned Desktops:
//! the two-display arm owns one per joined display, and the explicit
//! `socket-burst-main` fallback owns exactly one on the main display.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::fixture_owned_space::EstablishedOwnedSpace;
use crate::fixture_post::{FixtureDriver, LiveTransport};
use crate::fixture_shared::{
    JoinedDisplay, join_two_displays, joined_fence, placement_on, spawn_join_placed,
};
use crate::live_leg::{FixtureRecord, LiveLeg, LiveLegTransport};

const CADENCES_MS: [u64; 2] = [0, 25];

/// Which owned Desktop slot the fixture window at spawn index `index` must
/// belong to. The two-display arm alternates the joined displays; the
/// main-only fallback pins every window to the single main-owned Desktop, so
/// it can never silently use the non-main display. Pure; unit-tested.
fn owned_slot(main_only: bool, index: usize) -> usize {
    if main_only { 0 } else { index % 2 }
}

fn partition_name(main_only: bool) -> &'static str {
    if main_only {
        "main-only"
    } else {
        "two-display"
    }
}

pub(crate) struct Placement {
    pub(crate) spaces: Vec<EstablishedOwnedSpace>,
    positions: [[i32; 2]; 2],
    displays: [JoinedDisplay; 2],
    main_only: bool,
    /// Main-only fallback: the non-main display's current captured before the
    /// single owned Desktop existed. It must stay exactly this SID; the
    /// two-display arm owns a Desktop there instead.
    non_main_current: Option<u64>,
    /// Calibration receipt (per-window CG bounds and exact expected/observed
    /// SID) proven before the product launches.
    receipt: Value,
}

/// Establish the owned Desktop(s). The two-display arm owns one on each
/// joined display; the main-only fallback owns exactly one on the main
/// display and leaves the non-main current untouched (fenced unchanged).
pub(crate) fn prepare(
    leg: &mut LiveLeg<LiveLegTransport>,
    main_only: bool,
) -> Result<Placement, (i32, String)> {
    use crate::ffi;
    let screens = ffi::ns_display_snapshot().map_err(fail)?;
    let rows = ffi::sls_display_rows().map_err(fail)?;
    let joined = join_two_displays(
        &rows,
        &screens,
        ffi::ns_separate_spaces(),
        core_graphics::display::CGDisplay::main().id,
    )
    .map_err(fail)?;
    let main_position = placement_on(&joined.main, &joined.non_main)
        .ok_or_else(|| fail("no scale-safe fixture placement on the main joined display"))?;
    let positions = if main_only {
        // Every measured window must open on the single main-owned Desktop.
        [main_position, main_position]
    } else {
        let non_main = placement_on(&joined.non_main, &joined.main).ok_or_else(|| {
            fail("no scale-safe fixture placement on the non-main joined display")
        })?;
        [main_position, non_main]
    };
    let displays = [joined.main, joined.non_main];
    use crate::fixture_owned_space::append_post_only_owned_space_on;
    if main_only {
        leg.prove_return_on(displays[0].row)?;
        let fresh = ffi::sls_display_rows().map_err(fail)?;
        let non_main_current = fresh
            .get(displays[1].row)
            .and_then(|row| row.current)
            .ok_or_else(|| {
                fail("non-main joined display current unreadable; refusing the main-only fallback")
            })?;
        let spaces = vec![append_post_only_owned_space_on(leg, displays[0].row)?];
        let placement = Placement {
            spaces,
            positions,
            displays,
            main_only: true,
            non_main_current: Some(non_main_current),
            receipt: Value::Null,
        };
        placement.check().map_err(fail)?;
        return Ok(placement);
    }
    for display in &displays {
        leg.prove_return_on(display.row)?;
    }
    let spaces = vec![
        append_post_only_owned_space_on(leg, displays[0].row)?,
        append_post_only_owned_space_on(leg, displays[1].row)?,
    ];
    let placement = Placement {
        spaces,
        positions,
        displays,
        main_only: false,
        non_main_current: None,
        receipt: Value::Null,
    };
    placement.check().map_err(fail)?;
    Ok(placement)
}

impl Placement {
    fn check(&self) -> Result<(), String> {
        joined_fence(&self.displays[0], self.spaces[0].sid, 2)?;
        match self.non_main_current {
            Some(current) => joined_fence(&self.displays[1], current, 2),
            None => joined_fence(&self.displays[1], self.spaces[1].sid, 2),
        }
    }

    /// The owned Desktop a window at spawn index `index` must join.
    fn expected_sid(&self, index: usize) -> u64 {
        self.spaces[owned_slot(self.main_only, index)].sid
    }

    /// The joined display that index is expected to open on.
    fn display_for(&self, index: usize) -> &JoinedDisplay {
        let slot = if self.main_only {
            0
        } else {
            owned_slot(false, index)
        };
        &self.displays[slot]
    }

    fn position_for(&self, index: usize) -> [i32; 2] {
        self.positions[if self.main_only {
            0
        } else {
            owned_slot(false, index)
        }]
    }

    /// The declared placement partition, written into both the success
    /// report and every refusal body so a reader can prove which mapping ran.
    fn declaration(&self) -> Value {
        json!({
            "arm": "socket-burst",
            "mode": partition_name(self.main_only),
            "main_only": self.main_only,
            "main": {"row": self.displays[0].row, "cg_id": self.displays[0].cg_id, "uuid": self.displays[0].uuid},
            "non_main": {"row": self.displays[1].row, "cg_id": self.displays[1].cg_id, "uuid": self.displays[1].uuid},
            "owned_sids": self.spaces.iter().map(|space| space.sid).collect::<Vec<_>>(),
            "non_main_fenced_current": self.non_main_current,
        })
    }

    /// Calibrate the owned Desktops before the product launches: one fixture
    /// window per owned Desktop through the shared spawn/place path, fenced
    /// on every owned current, with an independent CG bounds plus exact SID
    /// read per window. Calibrations are closed here through the guarded
    /// nonce-bound socket and proved absent, so only measured startup windows
    /// are alive when the product launches and teardown never double-closes.
    pub(crate) fn calibrate(
        &mut self,
        leg: &mut LiveLeg<LiveLegTransport>,
        fixture: &FixtureRecord,
        nonce: &str,
        driver: &FixtureDriver<'_, LiveTransport>,
    ) -> Result<(), (i32, String)> {
        let mut windows = Vec::new();
        let mut spawned: Vec<(String, u32)> = Vec::new();
        let mut failure: Option<String> = None;
        for index in 0..self.spaces.len() {
            let caller = format!("cal-{index}");
            let sid = self.spaces[index].sid;
            let display = self.display_for(index).clone();
            let position = self.position_for(index);
            let window = match spawn_join_placed(
                leg,
                fixture.pid,
                &fixture.socket_path,
                nonce,
                &caller,
                sid,
                position,
                driver,
                || self.check(),
            ) {
                Ok(window) => window,
                Err(error) => {
                    // Stop forward effects here. Any window the shared path
                    // already registered is closed by the ordinary teardown,
                    // never by an improvised branch inside calibration.
                    failure = Some(format!("calibration {caller}: {error}"));
                    break;
                }
            };
            spawned.push(window.clone());
            let (name, wid) = window;
            let membership = crate::ffi::sls_spaces_for_window(wid);
            let bounds = cg_window_bounds(fixture.pid, wid);
            let mut entry = json!({
                "caller": name,
                "wid": wid,
                "display": {"row": display.row, "cg_id": display.cg_id, "uuid": display.uuid},
                "expected_sid": sid,
                "expected_display_bounds": display.bounds,
                "expected_window_bounds": {"x": position[0], "y": position[1], "w": 400, "h": 300},
            });
            match (&membership, &bounds) {
                (Ok(sids), Ok(bounds)) => {
                    entry["observed_sids"] = json!(sids);
                    entry["observed_cg_bounds"] = json!(bounds);
                    if sids.as_slice() != [sid] {
                        windows.push(entry);
                        failure = Some(format!(
                            "calibration window {caller} wid {wid} is on {sids:?}, expected exactly [{sid}]"
                        ));
                        break;
                    }
                    if !bounds_inside(&display, *bounds) {
                        windows.push(entry);
                        failure = Some(format!(
                            "calibration window {caller} wid {wid} CG bounds are outside the joined display"
                        ));
                        break;
                    }
                }
                (membership, bounds) => {
                    if let Err(error) = membership {
                        entry["membership_error"] = json!(error);
                    }
                    if let Err(error) = bounds {
                        entry["cg_bounds_error"] = json!(error);
                    }
                    windows.push(entry);
                    failure = Some(format!(
                        "calibration window {caller} wid {wid} membership or CG bounds are unreadable"
                    ));
                    break;
                }
            }
            windows.push(entry);
        }
        let mut close_errors = Vec::new();
        let spawned_count = spawned.len();
        if failure.is_none() {
            // Only a proven calibration closes its windows here, through the
            // guarded nonce-bound socket with an absence proof. A refused
            // calibration leaves every registration to ordinary teardown.
            for (caller, wid) in spawned {
                if let Err(error) = leg.close_owned_window(&caller, wid) {
                    close_errors.push(json!({"caller": caller, "wid": wid, "error": error}));
                }
            }
        }
        self.receipt = json!({
            "mode": partition_name(self.main_only),
            "main_only": self.main_only,
            "windows": windows,
            "closed_windows": if failure.is_none() { spawned_count - close_errors.len() } else { 0 },
            "teardown_owned_windows": if failure.is_none() { 0 } else { spawned_count },
            "close_errors": close_errors,
        });
        let refuse = |error: String| {
            (
                1,
                json!({"stage": "socket-burst-calibration", "error": error, "calibration": self.receipt.clone()})
                    .to_string(),
            )
        };
        if let Some(error) = failure {
            return Err(refuse(error));
        }
        if self.receipt["close_errors"]
            .as_array()
            .is_some_and(|errors| !errors.is_empty())
        {
            return Err(refuse(
                "calibration windows were not proved absent after the guarded close".to_owned(),
            ));
        }
        Ok(())
    }

    /// Compact failure ledger: expected and observed CG bounds plus the exact
    /// SID each caller/wid was derived to need from the declared display
    /// partition. Sampler arrays stay in the completed cadence reports only.
    fn diagnostic(&self, pid: u32, gap_ms: u64, windows: &[(String, u32)]) -> Value {
        let cg = crate::ffi::cg_window_list_basic().ok();
        let observed: Vec<Value> = windows
            .iter()
            .enumerate()
            .map(|(index, (caller, wid))| {
                let display = self.display_for(index);
                json!({
                    "gap_ms": gap_ms,
                    "caller": caller,
                    "wid": wid,
                    "display": {"row": display.row, "cg_id": display.cg_id},
                    "expected_sid": self.expected_sid(index),
                    "observed_sids": match crate::ffi::sls_spaces_for_window(*wid) {
                        Ok(sids) => json!(sids),
                        Err(error) => json!({"error": error}),
                    },
                    "expected_display_bounds": display.bounds,
                    "observed_cg_bounds": cg
                        .as_ref()
                        .and_then(|list| list.iter().find(|entry| entry.pid == pid && entry.wid == *wid))
                        .map(|entry| json!(entry.bounds)),
                })
            })
            .collect();
        json!({"mode": partition_name(self.main_only), "windows": observed})
    }
}

fn cg_window_bounds(pid: u32, wid: u32) -> Result<crate::ffi::CgBounds, String> {
    crate::ffi::cg_window_list_basic()
        .map_err(|error| format!("CG window list unreadable ({error})"))?
        .into_iter()
        .find(|entry| entry.pid == pid && entry.wid == wid)
        .map(|entry| entry.bounds)
        .ok_or_else(|| "window absent from the CG window list".to_owned())
}

/// The observed window's centre must sit inside the joined display it was
/// placed on. Integer placement origins are scale-safe for either joined
/// scale, and CG bounds are read in the same top-left points as the join.
fn bounds_inside(display: &JoinedDisplay, bounds: crate::ffi::CgBounds) -> bool {
    let center_x = bounds.x + bounds.w / 2.0;
    let center_y = bounds.y + bounds.h / 2.0;
    center_x >= display.bounds.x
        && center_x <= display.bounds.x + display.bounds.w
        && center_y >= display.bounds.y
        && center_y <= display.bounds.y + display.bounds.h
}

fn fail(error: impl std::fmt::Display) -> (i32, String) {
    (1, format!("socket-burst: {error}"))
}

fn spawn(id: &str, position: [i32; 2]) -> Value {
    json!({"op":"spawn", "windows":[{"id":id,"size_px":[400,300],"position_outer_px":position}]})
}

fn churn(ids: &[String], positions: [[i32; 2]; 2], pass: usize) -> Vec<Value> {
    let mut actions = Vec::with_capacity(3 * ids.len() * 2);
    for (idx, id) in ids.iter().cycle().take(2 * ids.len()).enumerate() {
        let extra = format!("extra-{pass}-{idx}");
        actions.push(spawn(&extra, positions[idx % 2]));
        actions.push(json!({"op":"set", "ids":[id], "patch":{"size_px":[450 + idx * 3,330]}}));
        actions.push(json!({"op":"close", "ids":[extra]}));
    }
    actions
}

/// Pipeline all requests before reading any replies. Replies attest request
/// acceptance only; the independent window sampler supplies frame evidence.
fn dispatch(
    fixture: &FixtureRecord,
    nonce: &str,
    actions: Vec<Value>,
    gap: Duration,
    placement: &Placement,
) -> Result<Vec<u64>, String> {
    let mut stream = UnixStream::connect(&fixture.socket_path).map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .map_err(|e| e.to_string())?;
    let mut expected = Vec::with_capacity(actions.len());
    let mut sent = Vec::with_capacity(actions.len());
    for (idx, mut action) in actions.into_iter().enumerate() {
        if idx > 0 && !gap.is_zero() {
            std::thread::sleep(gap);
        }
        if crate::space_drag_diag_live::diag_interrupted()
            || crate::ffi::session_state().lock != crate::ffi::SessionLock::Unlocked
        {
            return Err("session locked, unreadable or interrupted before socket write".to_owned());
        }
        placement.check()?;
        let identity = crate::fixture_post::fixture_process_identity(fixture.pid)?;
        if identity.bundle.as_deref() != Some(crate::fixture_leg::FIXTURE_SCOPE)
            || identity.exe.as_deref() != Some(fixture.exe.as_str())
            || identity.launch.as_deref() != Some(fixture.launch.as_str())
        {
            return Err("fixture lifetime drifted before socket write".to_owned());
        }
        let op = action["op"]
            .as_str()
            .ok_or("fixture action without an op")?;
        expected.push(match op {
            "spawn" => &["size_px", "position_outer_px"][..],
            "set" => &["size_px"][..],
            "close" => &[][..],
            _ => return Err(format!("unsupported fixture burst operation {op}")),
        });
        action["v"] = json!(1);
        action["request_id"] = json!(idx.to_string());
        action["nonce"] = json!(nonce);
        let mut line = serde_json::to_vec(&action).map_err(|e| e.to_string())?;
        line.push(b'\n');
        stream.write_all(&line).map_err(|e| e.to_string())?;
        sent.push(crate::ffi::host_now_ns().ok_or("native monotonic clock unreadable")?);
    }
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    for (idx, expected_fields) in expected.into_iter().enumerate() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("fixture burst reply deadline elapsed".to_owned());
        }
        reader
            .get_ref()
            .set_read_timeout(Some(remaining))
            .map_err(|e| e.to_string())?;
        line.clear();
        reader.read_line(&mut line).map_err(|e| e.to_string())?;
        let reply: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        if !accepted_reply(&reply, idx, expected_fields) {
            return Err(format!(
                "fixture rejected request {idx} or a window operation"
            ));
        }
    }
    Ok(sent)
}

fn accepted_reply(reply: &Value, id: usize, expected_fields: &[&str]) -> bool {
    let Some(windows) = reply["result"]["windows"].as_array() else {
        return false;
    };
    reply["request_id"].as_str() == Some(id.to_string().as_str())
        && reply["ok"].as_bool() == Some(true)
        && !windows.is_empty()
        && windows.iter().all(|row| {
            row["ok"].as_bool() == Some(true)
                && expected_fields.iter().all(|expected| {
                    row["fields"].as_array().is_some_and(|fields| {
                        fields.iter().any(|field| {
                            field["field"].as_str() == Some(*expected)
                                && field["status"].as_str() == Some("accepted")
                        })
                    })
                })
        })
}

fn measure(
    fixture: &FixtureRecord,
    log: &Path,
    send: impl FnOnce() -> Result<Vec<u64>, String>,
) -> Result<Value, String> {
    use crate::fixture_burst::{FrameSampler, Population, trace_offset};
    let sampler = FrameSampler::start(fixture.pid, Population::OpenLayerZeroOnscreen, 10)?;
    let trace_start = trace_offset(log);
    let sent_ns = send()?;
    let reply_done_ns = crate::ffi::host_now_ns().ok_or("native monotonic clock unreadable")?;
    let trace_dispatch_end = trace_offset(log);
    let deadline = Instant::now() + Duration::from_secs(5);
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        if crate::space_drag_diag_live::diag_interrupted()
            || crate::ffi::session_state().lock != crate::ffi::SessionLock::Unlocked
        {
            return Err(
                "session locked, unreadable or interrupted during frame readback".to_owned(),
            );
        }
        std::thread::sleep(remaining.min(Duration::from_millis(25)));
    }
    let samples = sampler.stop();
    Ok(json!({
        "sent_ns": sent_ns,
        "reply_done_ns": reply_done_ns,
        "trace_start": trace_start,
        "trace_dispatch_end": trace_dispatch_end,
        "trace_end": trace_offset(log),
        "samples": samples,
    }))
}

pub(crate) fn run(
    leg: &mut LiveLeg<LiveLegTransport>,
    fixture: &FixtureRecord,
    nonce: &str,
    placement: &Placement,
    log: &Path,
    count: usize,
    post_setup: Option<&Value>,
) -> Result<Value, (i32, String)> {
    let mut completed: Vec<Value> = Vec::new();
    let mut last_joined: Vec<(String, u32)> = Vec::new();
    let mut last_gap = 0;
    if let Err(error) = run_cadences(
        leg,
        fixture,
        nonce,
        placement,
        log,
        count,
        &mut completed,
        &mut last_joined,
        &mut last_gap,
    ) {
        // A later-stage refusal keeps the proven setup/calibration body, every
        // completed startup sampler (with its samples) and one compact
        // placement/CG-SLS ledger. The whole body is structured teardown
        // evidence, serialized into the on-disk residue artifact and the
        // failure envelope; it is not safety residue.
        let ledger = placement.diagnostic(fixture.pid, last_gap, &last_joined);
        let body = refusal_body(
            placement.main_only,
            &placement.receipt,
            post_setup,
            &completed,
            &ledger,
            &error,
        );
        leg.note_burst_evidence(body.clone());
        return Err((1, body.to_string()));
    }
    Ok(json!({
        "arm":"socket-burst",
        "pid":fixture.pid,
        "product_log":log,
        "windows_per_cadence":count,
        "placement":placement.declaration(),
        "calibration":placement.receipt.clone(),
        "bursts":completed,
        "owned_spaces":placement.spaces.iter().map(|space| space.evidence.evidence()).collect::<Vec<_>>(),
    }))
}

#[allow(clippy::too_many_arguments)] // one owned cadence state each
fn run_cadences(
    leg: &mut LiveLeg<LiveLegTransport>,
    fixture: &FixtureRecord,
    nonce: &str,
    placement: &Placement,
    log: &Path,
    count: usize,
    completed: &mut Vec<Value>,
    last_joined: &mut Vec<(String, u32)>,
    last_gap: &mut u64,
) -> Result<(), String> {
    for (pass, ms) in CADENCES_MS.into_iter().enumerate() {
        *last_gap = ms;
        last_joined.clear();
        placement.check()?;
        let ids: Vec<_> = (0..count).map(|i| format!("base-{pass}-{i}")).collect();
        let startup: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(idx, id)| spawn(id, placement.position_for(idx)))
            .collect();
        let measure = |actions| {
            measure(fixture, log, || {
                dispatch(
                    fixture,
                    nonce,
                    actions,
                    Duration::from_millis(ms),
                    placement,
                )
            })
            .map_err(|error| format!("cadence {ms}ms dispatch: {error}"))
        };
        let startup =
            measure(startup).map_err(|error| format!("cadence {ms}ms startup: {error}"))?;
        // Retain the sampler before any later stage can refuse.
        let entry = completed.len();
        completed.push(json!({"gap_ms":ms, "startup":startup}));
        let joined = crate::fixture_leg::join_fixture_windows(
            fixture.pid,
            &fixture.socket_path,
            nonce,
            &ids,
        )
        .map_err(|error| format!("cadence {ms}ms join: {error}"))?;
        // Retain the joined identities before the membership proof so a
        // refusal still names the exact caller/wid set it observed.
        last_joined.clone_from(&joined);
        completed[entry]["windows"] = json!(joined.clone());
        // Exact singleton membership against the declared display mapping:
        // both variants demand the expected SID independent of observation
        // (contains() alone would accept a window spanning an extra Space).
        for (index, (caller, wid)) in joined.iter().enumerate() {
            let expected = placement.expected_sid(index);
            crate::fixture_owned_space::await_window_on_owned_space(
                *wid,
                expected,
                "socket-burst opening membership",
                crate::fixture_shared::ENTRY_WAIT_MS,
            )
            .map_err(|error| {
                format!(
                    "cadence {ms}ms caller {caller} wid {wid} is not the exact singleton member of its expected Desktop {expected}: {error}"
                )
            })?;
        }
        placement.check()?;
        let churn = measure(churn(&ids, placement.positions, pass))
            .map_err(|error| format!("cadence {ms}ms churn: {error}"))?;
        completed[entry]["churn"] = churn;
        if ms == 0 {
            dispatch(
                fixture,
                nonce,
                vec![json!({"op":"close", "ids":ids})],
                Duration::ZERO,
                placement,
            )
            .map_err(|error| format!("cadence {ms}ms close: {error}"))?;
        } else {
            for (id, wid) in joined {
                leg.note_owned_window(&id, fixture.pid, wid);
            }
        }
    }
    Ok(())
}

/// The burst refusal body: the proven post-setup body (calibration plus the
/// shell-presentation checkpoint), each completed cadence report including
/// its startup sampler, and the compact expected/observed ledger. The
/// success report carries the same evidence once (never duplicated here).
fn refusal_body(
    main_only: bool,
    calibration: &Value,
    post_setup: Option<&Value>,
    completed: &[Value],
    ledger: &Value,
    error: &str,
) -> Value {
    json!({
        "arm": "socket-burst",
        "main_only": main_only,
        "stage": "socket-burst",
        "partition": partition_name(main_only),
        "error": error,
        "post_setup": {
            "calibration": calibration,
            "shell_presentation": post_setup.cloned().unwrap_or(Value::Null),
        },
        "completed": completed,
        "diagnostic": ledger,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_burst_interleaves_owned_churn_without_space_operations() {
        let positions = [[50, 70], [-750, 70]];
        let ids = ["base-0-0".to_owned(), "base-0-1".to_owned()];
        let actions = churn(&ids, positions, 0);
        assert_eq!(actions.len(), 12);
        let (triples, _) = actions.as_chunks::<3>();
        for (index, triple) in triples.iter().enumerate() {
            let extra = format!("extra-0-{index}");
            assert_eq!(triple[0], spawn(&extra, positions[index % 2]));
            assert_eq!(triple[1]["op"], "set");
            assert_eq!(triple[1]["ids"], json!([ids[index % 2]]));
            assert_eq!(triple[2], json!({"op":"close", "ids":[extra]}));
        }
    }

    #[test]
    fn socket_burst_checks_correlated_per_window_replies() {
        let close = json!({"request_id":"0","ok":true,"result":{"windows":[{"ok":true}]}});
        assert!(accepted_reply(&close, 0, &[]));
        assert!(!accepted_reply(&close, 1, &[]));
        assert!(!accepted_reply(&close, 0, &["size_px"]));

        let mut set = close;
        set["result"]["windows"][0]["fields"] = json!([{"field":"size_px","status":"accepted"}]);
        assert!(accepted_reply(&set, 0, &["size_px"]));
        set["result"]["windows"][0]["fields"][0]["status"] = json!("unsupported");
        assert!(!accepted_reply(&set, 0, &["size_px"]));
    }

    #[test]
    fn socket_burst_main_partition_pins_every_window_to_the_single_owned_desktop() {
        for index in [0, 1, 2, 3, 5] {
            assert_eq!(owned_slot(true, index), 0, "main-only index {index}");
        }
        assert_eq!(owned_slot(false, 0), 0);
        assert_eq!(owned_slot(false, 1), 1);
        assert_eq!(owned_slot(false, 2), 0);
        let mut slots: Vec<usize> = (0..4).map(|index| owned_slot(false, index)).collect();
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots, vec![0, 1]);
        assert!((0..4).all(|index| owned_slot(true, index) == 0));
        assert_eq!(partition_name(true), "main-only");
        assert_eq!(partition_name(false), "two-display");
    }

    #[test]
    fn socket_burst_refusal_retains_calibration_and_completed_startup() {
        let calibration = json!({
            "mode": "two-display",
            "windows": [{"caller": "cal-0", "wid": 11, "expected_sid": 608, "observed_sids": [607]}],
            "close_errors": [],
        });
        let startup = json!({"gap_ms": 0, "samples": [{"wid": 1, "layer": 0}]});
        let completed = vec![json!({"gap_ms": 0, "startup": startup})];
        let ledger = json!({
            "mode": "two-display",
            "windows": [{"caller": "base-0-0", "wid": 1, "expected_sid": 608, "observed_sids": [607]}],
        });
        let presentation = json!({"outcome": "proven"});
        let body = refusal_body(
            false,
            &calibration,
            Some(&presentation),
            &completed,
            &ledger,
            "wrong opening membership",
        );
        assert_eq!(body["arm"], "socket-burst");
        assert_eq!(body["partition"], "two-display");
        assert_eq!(body["post_setup"]["calibration"], calibration);
        assert_eq!(
            body["post_setup"]["shell_presentation"]["outcome"],
            "proven"
        );
        assert_eq!(body["completed"][0]["startup"]["samples"][0]["wid"], 1);
        assert_eq!(body["diagnostic"]["windows"][0]["expected_sid"], 608);
        assert_eq!(
            body["diagnostic"]["windows"][0]["observed_sids"],
            json!([607])
        );
        assert_eq!(body["error"], "wrong opening membership");
        // No sampler array is duplicated into the ledger or the setup body.
        assert!(body["post_setup"].get("samples").is_none());
        assert!(body["diagnostic"].get("samples").is_none());
    }
}
