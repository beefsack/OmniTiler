//! Non-input frame bursts against one signed fixture on two owned Desktops.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::fixture_owned_space::{EstablishedOwnedSpace, await_joined_on_owned_space};
use crate::fixture_shared::{JoinedDisplay, join_two_displays, joined_fence, placement_on};
use crate::live_leg::{FixtureRecord, LiveLeg, LiveLegTransport};

const CADENCES_MS: [u64; 2] = [0, 25];

pub(crate) struct Placement {
    pub(crate) spaces: [EstablishedOwnedSpace; 2],
    positions: [[i32; 2]; 2],
    displays: [JoinedDisplay; 2],
}

pub(crate) fn prepare(leg: &mut LiveLeg<LiveLegTransport>) -> Result<Placement, (i32, String)> {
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
    let positions = [
        placement_on(&joined.main, &joined.non_main),
        placement_on(&joined.non_main, &joined.main),
    ];
    let [Some(main), Some(non_main)] = positions else {
        return Err(fail(
            "no scale-safe fixture placement on both joined displays",
        ));
    };
    let displays = [joined.main, joined.non_main];
    for display in &displays {
        leg.prove_return_on(display.row)?;
    }
    use crate::fixture_owned_space::append_post_only_owned_space_on;
    let spaces = [
        append_post_only_owned_space_on(leg, displays[0].row)?,
        append_post_only_owned_space_on(leg, displays[1].row)?,
    ];
    let placement = Placement {
        spaces,
        positions: [main, non_main],
        displays,
    };
    placement.check().map_err(fail)?;
    Ok(placement)
}

impl Placement {
    fn check(&self) -> Result<(), String> {
        for (display, owned) in self.displays.iter().zip(&self.spaces) {
            joined_fence(display, owned.sid)?;
        }
        Ok(())
    }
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
) -> Result<Value, (i32, String)> {
    let mut reports = Vec::new();
    for (pass, ms) in CADENCES_MS.into_iter().enumerate() {
        placement.check().map_err(fail)?;
        let ids: Vec<_> = (0..count).map(|i| format!("base-{pass}-{i}")).collect();
        let startup: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(idx, id)| spawn(id, placement.positions[idx % 2]))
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
            .map_err(fail)
        };
        let startup = measure(startup)?;
        let joined = crate::fixture_leg::join_fixture_windows(
            fixture.pid,
            &fixture.socket_path,
            nonce,
            &ids,
        )
        .map_err(fail)?;
        for (index, space) in placement.spaces.iter().enumerate() {
            let windows: Vec<_> = joined.iter().skip(index).step_by(2).cloned().collect();
            await_joined_on_owned_space(&windows, space.sid)
                .map_err(|e| fail(format_args!("wrong opening membership: {e:?}")))?;
        }
        placement.check().map_err(fail)?;
        let churn = measure(churn(&ids, placement.positions, pass))?;
        reports.push(json!({"gap_ms":ms, "windows":joined, "startup":startup, "churn":churn}));
        if ms == 0 {
            dispatch(
                fixture,
                nonce,
                vec![json!({"op":"close", "ids":ids})],
                Duration::ZERO,
                placement,
            )
            .map_err(fail)?;
        } else {
            for (id, wid) in joined {
                leg.note_owned_window(&id, fixture.pid, wid);
            }
        }
    }
    Ok(json!({
        "arm":"socket-burst",
        "pid":fixture.pid,
        "product_log":log,
        "windows_per_cadence":count,
        "bursts":reports,
        "owned_spaces":placement.spaces.each_ref().map(|space| space.evidence.evidence()),
    }))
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
        for (index, triple) in actions.chunks_exact(3).enumerate() {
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
}
