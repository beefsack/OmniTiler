use super::{
    CandidateStatus, classify_candidate, classify_candidate_for_hide, install_member_tag,
    read_window_intent, write_window_intent,
};
use crate::ffi::test_window::OwnedWindow;
use crate::model::ProcessIdentity;
use crate::product_hide::project_topmost_hide_allowed;

struct OwnedFixture {
    owned: OwnedWindow,
}

impl OwnedFixture {
    fn create(topmost: bool) -> OwnedFixture {
        let owned = if topmost {
            OwnedWindow::create_topmost("hide-topmost-test", 0, 0, 100, 100)
        } else {
            OwnedWindow::create("hide-topmost-test", 0, 0, 100, 100, false)
        }
        .expect("invisible own-process test window creates");
        assert!(
            owned.hwnd() != 0,
            "invisible own-process test window creates"
        );
        OwnedFixture { owned }
    }

    fn hwnd(&self) -> u64 {
        self.owned.hwnd()
    }

    fn refusal_code(status: CandidateStatus) -> Option<&'static str> {
        match status {
            CandidateStatus::Admissible(_)
            | CandidateStatus::Retained(_)
            | CandidateStatus::Absent
            | CandidateStatus::Uncertain => None,
            CandidateStatus::Refused(code) => Some(code),
        }
    }
}

fn fake_owner() -> ProcessIdentity {
    let real = crate::native::current_identity().expect("current identity reads");
    let pid = real.pid.wrapping_add(0x1_0000).max(1);
    assert_ne!(pid, real.pid, "fake owner differs from window owner");
    ProcessIdentity {
        pid,
        process_creation: real.process_creation.clone(),
        user_sid: real.user_sid.clone(),
        session_id: real.session_id,
        exe_path: real.exe_path.clone(),
    }
}

fn runner_is_medium() -> bool {
    // Own-process windows inherit the runner integrity level, and the
    // integrity gate (product_hide.rs) precedes the topmost/visibility
    // gates. Medium runners reach those gates; elevated runners stop at
    // "integrity" before them.
    crate::native::current_integrity_level()
        .ok()
        .is_some_and(crate::lifecycle::is_medium_rid)
}

#[test]
fn normal_tile_without_band_never_hits_topmost_gate() {
    let window = OwnedFixture::create(false);
    let owner = fake_owner();
    // Actual classification: an invisible non-topmost window reaches the
    // visibility gate, proving no topmost refusal without a band.
    // Non-medium runners stop at the earlier integrity gate instead.
    let expected = if runner_is_medium() {
        Some("not-visible")
    } else {
        Some("integrity")
    };
    assert_eq!(
        OwnedFixture::refusal_code(classify_candidate(window.hwnd(), &owner)),
        expected
    );
    assert_eq!(
        OwnedFixture::refusal_code(classify_candidate_for_hide(window.hwnd(), &owner, false)),
        expected
    );
    assert_eq!(
        OwnedFixture::refusal_code(classify_candidate_for_hide(window.hwnd(), &owner, true)),
        expected
    );
    assert!(!project_topmost_hide_allowed(None, false));
}

#[test]
fn preexisting_band_refuses_without_bypass() {
    let window = OwnedFixture::create(true);
    let owner = fake_owner();
    // Blanket path and hide path without the flag both refuse topmost.
    // Non-medium runners stop at the earlier integrity gate instead.
    let expected = if runner_is_medium() {
        Some("topmost")
    } else {
        Some("integrity")
    };
    assert_eq!(
        OwnedFixture::refusal_code(classify_candidate(window.hwnd(), &owner)),
        expected
    );
    assert_eq!(
        OwnedFixture::refusal_code(classify_candidate_for_hide(window.hwnd(), &owner, false)),
        expected
    );
    // Unknown history and preexisting prior never authenticate.
    assert!(!project_topmost_hide_allowed(None, true));
    assert!(!project_topmost_hide_allowed(Some(true), true));
}

#[test]
fn project_raised_band_bypasses_only_with_flag() {
    let window = OwnedFixture::create(true);
    let owner = fake_owner();
    // Same live topmost window: the flag moves actual classification past
    // the topmost gate to the next gate (invisible, so not-visible),
    // proving the bypass without clearing the band. Non-medium runners
    // stop at the earlier integrity gate even with the flag.
    let expected = if runner_is_medium() {
        Some("not-visible")
    } else {
        Some("integrity")
    };
    assert_eq!(
        OwnedFixture::refusal_code(classify_candidate_for_hide(window.hwnd(), &owner, true)),
        expected
    );
    assert!(project_topmost_hide_allowed(Some(false), true));
}

#[test]
fn marker_alone_never_authorizes_recycled_identity_refuses() {
    let window = OwnedFixture::create(true);
    let owner = fake_owner();
    let _tag = install_member_tag(window.hwnd(), std::process::id())
        .expect("member tag installs on the owned window");
    write_window_intent(window.hwnd(), Some(true), None)
        .expect("float intent writes on the owned window");
    assert_eq!(
        read_window_intent(window.hwnd()),
        Some((Some(true), None)),
        "the packed slot round-trips the explicit float intent"
    );
    // A present float marker without the runtime flag still refuses
    // topmost: markers never authorize hiding. A recycled identity has no
    // exact runtime key (`None`), so it refuses the same way. Non-medium
    // runners stop at the earlier integrity gate instead.
    let refused = if runner_is_medium() {
        Some("topmost")
    } else {
        Some("integrity")
    };
    let bypassed = if runner_is_medium() {
        Some("not-visible")
    } else {
        Some("integrity")
    };
    assert_eq!(
        OwnedFixture::refusal_code(classify_candidate(window.hwnd(), &owner)),
        refused
    );
    assert_eq!(
        OwnedFixture::refusal_code(classify_candidate_for_hide(window.hwnd(), &owner, false)),
        refused
    );
    assert!(!project_topmost_hide_allowed(None, true));
    // The authenticated flag still bypasses with the marker present,
    // proving the flag (not the marker) is the authority.
    assert_eq!(
        OwnedFixture::refusal_code(classify_candidate_for_hide(window.hwnd(), &owner, true)),
        bypassed
    );
    let _ = write_window_intent(window.hwnd(), None, None);
}
