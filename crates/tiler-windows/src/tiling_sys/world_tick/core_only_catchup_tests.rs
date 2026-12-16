use super::*;
use crate::model::ProcessIdentity;
use crate::native_guards::WindowKey;
use tiler_core::geometry::Rect;
use tiler_core::world_report::FullscreenOwner;

fn me() -> ProcessIdentity {
    ProcessIdentity {
        pid: 4242,
        process_creation: "proc-4242".to_owned(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Apps\\app.exe".to_owned(),
    }
}

fn member_identity(pid: u32, creation: &str) -> ProcessIdentity {
    ProcessIdentity {
        pid,
        process_creation: creation.to_owned(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Apps\\app.exe".to_owned(),
    }
}

fn area() -> MonitorArea {
    MonitorArea {
        device: "DEV1".to_owned(),
        work: Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1040,
        },
        full: Rect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        },
        dpi: 96,
    }
}

fn observed_fullscreen(hwnd: u64, token: &str, pid: u32, creation: &str) -> ObservedWindow {
    let visible = Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    };
    let outer = Rect {
        x: -8,
        y: -8,
        w: 1936,
        h: 1096,
    };
    ObservedWindow {
        hwnd,
        token: token.to_owned(),
        outer,
        visible,
        insets: crate::tiling::FrameInsets::measure(outer, visible),
        identity: crate::tiling_sys::ObservedTarget {
            hwnd,
            pid,
            process_creation: creation.to_owned(),
            exe_path: "C:\\Apps\\app.exe".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
        },
        facts: crate::tiling::WindowFacts {
            visible: true,
            minimized: false,
            maximized: false,
            cloaked: false,
            elevated: false,
            shell_kind: crate::tiling::ShellKind::Clear,
            tool_window: false,
            owned: false,
            topmost: false,
            captionless_fullscreen: true,
            no_activate: false,
            dialog: false,
        },
        member_tag: Some("tag-catchup".to_owned()),
    }
}

#[test]
fn core_only_catchup_carries_fullscreen_meta_and_intent() {
    // A window that first admits during the core-only catch-up must ride
    // the same canonical fullscreen ownership and intent-storage reads
    // as the full observation tick, not lose restart intent. The packed
    // slot is fenced to an exact live (pid, creation, tag), so the fixture
    // owns a real message-only window and writes that slot for its exact
    // lifetime exactly as the restart fixtures do.
    let window = crate::ffi::TestWindow::create_message_only(
        "OmniTilerCoreOnlyCatchupTest",
        "core-only-catchup",
    )
    .expect("message-only test window creates");
    let hwnd = window.hwnd();
    let real = crate::native::current_identity().expect("current identity reads");
    let tag = crate::product_hide::sys::install_member_tag(hwnd, real.pid)
        .expect("member tag installs on the owned window");
    let key = WindowKey {
        hwnd,
        pid: real.pid,
        creation: real.process_creation.clone(),
    };
    // Canonical packed-slot write for this exact fixture lifetime: the
    // fresh lifetime fence reads this slot, never a manually seeded
    // snapshot.
    crate::product_hide::sys::write_intent_slot_for(
        &key,
        &tag,
        crate::tiling_sys::IntentStorage {
            float: Some(false),
            sticky_prior: None,
        },
    )
    .expect("packed intent slot writes for the exact lifetime");
    let mut state = crate::tiling_sys::rmax03_adapter_tests::test_state();
    state.ensure_device("DEV1");
    state
        .member_tokens
        .insert(key.clone(), "w-catchup".to_owned());
    state.member_identity.insert(
        key.clone(),
        member_identity(real.pid, &real.process_creation),
    );
    state.member_tags.insert(key.clone(), tag.clone());
    inject_fullscreen_meta(
        hwnd,
        FullscreenMeta {
            changed: 0,
            was_maximized: false,
            frame: None,
        },
    );
    let observed = vec![observed_fullscreen(
        hwnd,
        "w-catchup",
        real.pid,
        &real.process_creation,
    )];
    let areas = vec![area()];
    let fulls = vec![Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    }];
    let report = run_observation_core_only(
        &mut state,
        &me(),
        &observed,
        &[],
        &areas,
        hwnd,
        &fulls,
        None,
    )
    .expect("core-only catch-up dispatches its observation");
    let fact = report
        .windows
        .iter()
        .find(|fact| fact.window.0 == "w-catchup")
        .expect("catch-up admission rides a fact row");
    assert_eq!(
        fact.fullscreen_owner,
        Some(FullscreenOwner::Tiler),
        "owned fullscreen metadata rides the catch-up capture"
    );
    assert_eq!(fact.fullscreen_exitable, Some(true));
    let intent = report
        .intent_records
        .iter()
        .find(|record| record.win.0 == "w-catchup")
        .expect("intent record rides the catch-up capture");
    assert!(
        intent.data.contains("\"float\":false"),
        "tile marker becomes the canonical intent record: {}",
        intent.data
    );
}
