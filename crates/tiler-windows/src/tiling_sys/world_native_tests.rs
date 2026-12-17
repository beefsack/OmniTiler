#![forbid(unsafe_code)]
//! Production-seam regressions over [`LiveNative`](super::LiveNative).
//!
//! Every test drives the real actuator type with fully scripted
//! [`NativePrimitives`](super::NativePrimitives) (no HWNDs, hooks, or live
//! effects) through the shared [`apply_world_reply`](super::world_diff::apply_world_reply)
//! proof gates or directly against the actuator. They prove the receipts
//! are never fabricated: setter lies, partial hide/reveal, identity drift,
//! fullscreen/hidden holds, and racing invalidation all hold without an
//! `Applied` outcome, while proven batches still settle.

use super::super::rmax03_adapter_tests::test_state;
use super::super::world_capture::{HiddenClaimRead, capture_world};
use super::super::world_diff::{
    FakeNative, FocusCallDiag, FreshHost, HostDiff, NativeOps, StateWrite, apply_world_reply,
};
use super::super::world_owner::WorldOwner;
use super::super::world_sequencer::AckOutcome;
use super::super::world_tick::merge_applied_transfers;
use super::{AdmitOutcome, LiveNative, NativePrimitives, Revealed};
use crate::model::{ProcessIdentity, WindowClaimKind, WindowIdentity, WindowShowState};
use crate::native_guards::WindowKey;
use crate::storage::LedgerStore;
use crate::tiling::{FrameInsets, ObservedTarget, WindowFacts};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use tiler_core::directional::{OutputId, WindowId};
use tiler_core::geometry::Rect;
use tiler_core::world_engine::WorldOutcome;
use tiler_core::world_report::{
    AfterShown, AfterShownMember, AfterShownScope, ScopeAuthority as Auth, ScopeStatus,
    StateProperty, TransferKind, WORLD_CONTRACT_VERSION, WindowDesire, WorldCommand,
};
fn ref_workspace(value: Option<&tiler_core::world_report::WorkspaceRef>) -> Option<&str> {
    match value {
        Some(tiler_core::world_report::WorkspaceRef::Logical { workspace, .. }) => {
            Some(workspace.0.as_str())
        }
        _ => None,
    }
}

const ADAPTER: &str = "adapter-1";
const GENERATION: &str = "gen-1";
const DEV1: &str = "DEV1";
const EXE: &str = "C:\\Apps\\app.exe";

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn win_key(hwnd: u64, pid: u32, creation: &str) -> WindowKey {
    WindowKey {
        hwnd,
        pid,
        creation: creation.to_owned(),
    }
}

fn plain_facts() -> WindowFacts {
    WindowFacts {
        visible: true,
        minimized: false,
        maximized: false,
        cloaked: false,
        elevated: false,
        shell_kind: crate::tiling::ShellKind::Clear,
        tool_window: false,
        owned: false,
        captionless_fullscreen: false,
        no_activate: false,
        topmost: false,
        dialog: false,
    }
}

fn identity_of(key: &WindowKey) -> ProcessIdentity {
    ProcessIdentity {
        pid: key.pid,
        process_creation: key.creation.clone(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: EXE.to_owned(),
    }
}

fn observed_for(
    key: &WindowKey,
    token: &str,
    vis: Rect,
    facts: WindowFacts,
) -> super::super::ObservedWindow {
    observed_for_with_exe(key, token, vis, facts, EXE)
}

/// [`observed_for`] with an explicit executable path for the observed
/// identity (foreground shell-vs-game separation). The basename only ever
/// reaches the trace; the full path stays in the observation.
fn observed_for_with_exe(
    key: &WindowKey,
    token: &str,
    vis: Rect,
    facts: WindowFacts,
    exe: &str,
) -> super::super::ObservedWindow {
    let outer = Rect {
        x: vis.x - 8,
        y: vis.y - 8,
        w: vis.w + 16,
        h: vis.h + 16,
    };
    super::super::ObservedWindow {
        hwnd: key.hwnd,
        token: token.to_owned(),
        outer,
        visible: vis,
        insets: FrameInsets::measure(outer, vis),
        identity: ObservedTarget {
            hwnd: key.hwnd,
            pid: key.pid,
            process_creation: key.creation.clone(),
            exe_path: exe.to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
        },
        facts,
        // Fresh visible-membership stamp, read independently of the proof
        // tag above (mirrors `observe_window`'s separate prop read).
        member_tag: Some("member-tag-1".to_owned()),
    }
}

// Scripted native state: thread-local maps keyed by HWND so parallel tests
// sharing a thread never observe each other (every test uses its own HWND
// base and resets first).
thread_local! {
    static S_OBSERVE: RefCell<HashMap<u64, super::super::ObservedWindow>> =
        RefCell::new(HashMap::new());
    static S_PID: RefCell<HashMap<u64, u32>> = RefCell::new(HashMap::new());
    /// Scripted live shell-window handle (`GetShellWindow`); `0` means
    /// unavailable. Reset per test.
    static S_SHELL: RefCell<u64> = const { RefCell::new(0) };
    /// Scripted shell-handle read sequence: popped per `shell_window`
    /// read while nonempty (mid-call shell drift analogue), else `S_SHELL`.
    /// Reset per test.
    static S_SHELL_SEQ: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// Scripted pid read sequence: popped per `window_pid` read whose HWND
    /// matches the front entry (mid-call recycle analogue); other HWNDs
    /// read `S_PID`. Reset per test.
    static S_PID_SEQ: RefCell<Vec<(u64, u32)>> = const { RefCell::new(Vec::new()) };
    /// Scripted identity read sequence: popped per `process_identity` read
    /// whose HWND matches the front entry (`None` = unreadable, fail
    /// closed); other HWNDs read `S_IDENT`. Reset per test.
    static S_IDENT_SEQ: RefCell<Vec<(u64, Option<ProcessIdentity>)>> =
        const { RefCell::new(Vec::new()) };
    /// Scripted system-shell-path read sequence: popped per
    /// `system_shell_path` read while nonempty, else `S_SYSTEM_SHELL`.
    /// Reset per test.
    static S_SYS_SEQ: RefCell<Vec<Option<String>>> = const { RefCell::new(Vec::new()) };
    /// Scripted hook-pending read sequence: popped per read while
    /// nonempty (mid-call invalidation analogue), else `S_HOOK`. Reset per
    /// test.
    static S_HOOK_SEQ: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    /// Scripted move/size read sequence: popped per read whose HWND
    /// matches the front entry (mid-call modal analogue); other HWNDs read
    /// `S_MOVE_SIZE`. Reset per test.
    static S_MOVE_SIZE_SEQ: RefCell<Vec<(u64, Option<bool>)>> = const { RefCell::new(Vec::new()) };
    /// Scripted observation-failure sequence: popped per observation whose
    /// HWND matches the front entry (`true` = unreadable, fail closed);
    /// other HWNDs read `S_OBSERVE`. Reset per test.
    static S_OBSERVE_FAIL_SEQ: RefCell<Vec<(u64, bool)>> = const { RefCell::new(Vec::new()) };
    /// Scripted expected system shell executable path (`None` = unreadable,
    /// fail closed). Reset per test.
    static S_SYSTEM_SHELL: RefCell<Option<String>> = const { RefCell::new(None) };
    static S_VISIBLE: RefCell<HashSet<u64>> = RefCell::new(HashSet::new());
    /// Scripted lightweight claim reads (`IsWindowVisible`'s dynamic shown
    /// state is taken from `S_VISIBLE`; the remaining fields are the
    /// window's real style/owner/class read, scripted by `script_live`).
    /// Independent of `S_OBSERVE`: a frame read can fail while the claim
    /// read still succeeds, exactly like the production lane.
    static S_HIDDEN_READ: RefCell<HashMap<u64, HiddenClaimRead>> =
        RefCell::new(HashMap::new());
    static S_ICONIC: RefCell<HashSet<u64>> = RefCell::new(HashSet::new());
    static S_SET_OK: RefCell<HashMap<u64, bool>> = RefCell::new(HashMap::new());
    static S_SET_CALLS: RefCell<Vec<(u64, Rect)>> = const { RefCell::new(Vec::new()) };
    static S_FG: RefCell<u64> = const { RefCell::new(0) };
    /// Scripted foreground race sequence: when nonempty, each foreground
    /// read pops the front entry instead of `S_FG`, so a test can move the
    /// foreground mid-call and prove the gate-time sample differs from the
    /// later post-veto sample. Reset per test.
    static S_FG_SEQ: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// Every scripted foreground read, in order. The refusal diagnostic's
    /// single foreground sample is the only trace-gated read: probe-budget
    /// tests count it here, proving zero added probing off-trace and on
    /// success and exactly one added read on a traced refusal.
    static S_FG_CALLS: RefCell<u64> = const { RefCell::new(0) };
    static S_FOCUS_OK: RefCell<HashMap<u64, bool>> = RefCell::new(HashMap::new());
    static S_TAG: RefCell<HashMap<u64, String>> = RefCell::new(HashMap::new());
    static S_HOOK: RefCell<bool> = const { RefCell::new(false) };
    static S_IDENT: RefCell<HashMap<u64, ProcessIdentity>> = RefCell::new(HashMap::new());
    /// Scripted per-window DPI (`None` = unreadable). Reset per test; the
    /// cross-DPI fake flips this on a monitor-changing write.
    static S_DPI: RefCell<HashMap<u64, u32>> = RefCell::new(HashMap::new());
    /// Scripted monitor DPI map: `(full, dpi)` entries the cross-DPI fake
    /// uses to resolve a written outer rect to its target DPI.
    static S_MONITORS: RefCell<Vec<(Rect, u32)>> = const { RefCell::new(Vec::new()) };
    /// Scripted racing game HWND for the veto test: when set, the
    /// cross-DPI fake raises a fullscreen foreground mid-call.
    static S_GAME_FG: RefCell<Option<u64>> = const { RefCell::new(None) };
    static S_ADMIT: RefCell<HashMap<u64, Result<WindowIdentity, AdmitOutcome>>> =
        RefCell::new(HashMap::new());
    static S_HIDE: RefCell<HashMap<u64, Result<WindowIdentity, String>>> =
        RefCell::new(HashMap::new());
    static S_REVEAL: RefCell<HashMap<u64, Result<Revealed, String>>> =
        RefCell::new(HashMap::new());
    static S_MOVE_SIZE: RefCell<HashMap<u64, Option<bool>>> = RefCell::new(HashMap::new());
    static S_ADMIT_CALLS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// Scripted live cursor position (`None` = unreadable). Warp writes
    /// update it so re-reads observe the move, like the real position.
    static S_CURSOR: RefCell<Option<(i32, i32)>> = const { RefCell::new(None) };
    /// Every scripted warp write attempted, in order.
    static S_WARP_CALLS: RefCell<Vec<(i32, i32)>> = const { RefCell::new(Vec::new()) };
    /// Scripted warp refusals for the offline lane.
    static S_FAIL_WARP: RefCell<bool> = const { RefCell::new(false) };
    /// Accepted focus posts recorded, in order (async model: no FG flip).
    static S_FOCUS_CALLS: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    /// Every scripted topmost-band setter attempt, in order. The fake
    /// always refuses so no test lane reaches a real setter.
    static S_TOPMOST_CALLS: RefCell<Vec<(u64, bool)>> = const { RefCell::new(Vec::new()) };
}

fn reset_script() {
    S_OBSERVE.with(|m| m.borrow_mut().clear());
    S_HIDDEN_READ.with(|m| m.borrow_mut().clear());
    S_PID.with(|m| m.borrow_mut().clear());
    S_SHELL.with(|m| *m.borrow_mut() = 0);
    S_SHELL_SEQ.with(|m| m.borrow_mut().clear());
    S_PID_SEQ.with(|m| m.borrow_mut().clear());
    S_IDENT_SEQ.with(|m| m.borrow_mut().clear());
    S_SYS_SEQ.with(|m| m.borrow_mut().clear());
    S_HOOK_SEQ.with(|m| m.borrow_mut().clear());
    S_MOVE_SIZE_SEQ.with(|m| m.borrow_mut().clear());
    S_OBSERVE_FAIL_SEQ.with(|m| m.borrow_mut().clear());
    S_SYSTEM_SHELL.with(|m| *m.borrow_mut() = None);
    S_VISIBLE.with(|m| m.borrow_mut().clear());
    S_ICONIC.with(|m| m.borrow_mut().clear());
    S_SET_OK.with(|m| m.borrow_mut().clear());
    S_SET_CALLS.with(|m| m.borrow_mut().clear());
    S_FG.with(|m| *m.borrow_mut() = 0);
    S_FG_SEQ.with(|m| m.borrow_mut().clear());
    S_FG_CALLS.with(|m| *m.borrow_mut() = 0);
    S_FOCUS_OK.with(|m| m.borrow_mut().clear());
    S_TAG.with(|m| m.borrow_mut().clear());
    S_HOOK.with(|m| *m.borrow_mut() = false);
    S_IDENT.with(|m| m.borrow_mut().clear());
    S_ADMIT.with(|m| m.borrow_mut().clear());
    S_HIDE.with(|m| m.borrow_mut().clear());
    S_REVEAL.with(|m| m.borrow_mut().clear());
    S_MOVE_SIZE.with(|m| m.borrow_mut().clear());
    S_ADMIT_CALLS.with(|m| m.borrow_mut().clear());
    S_DPI.with(|m| m.borrow_mut().clear());
    S_MONITORS.with(|m| m.borrow_mut().clear());
    S_GAME_FG.with(|m| *m.borrow_mut() = None);
    S_CURSOR.with(|m| *m.borrow_mut() = None);
    S_WARP_CALLS.with(|m| m.borrow_mut().clear());
    S_FAIL_WARP.with(|m| *m.borrow_mut() = false);
    S_FOCUS_CALLS.with(|m| m.borrow_mut().clear());
    S_TOPMOST_CALLS.with(|m| m.borrow_mut().clear());
}

fn script_claim(hwnd: u64, identity: &ProcessIdentity) -> WindowIdentity {
    WindowIdentity {
        hwnd,
        process: identity.clone(),
        tag: format!("nonce-{hwnd}"),
        kind: WindowClaimKind::Product,
        show: WindowShowState::default(),
    }
}

/// Hide-claim identity with a well-formed claim tag (16 lowercase hex,
/// never zero): capture's claim association proof (`valid_claim_tag`)
/// fails closed on the `nonce-*` script tags, which is correct for
/// negative tests but would mask the positive receipt path.
fn valid_claim(hwnd: u64, identity: &ProcessIdentity) -> WindowIdentity {
    WindowIdentity {
        hwnd,
        process: identity.clone(),
        tag: "abcdef1234567890".to_owned(),
        kind: WindowClaimKind::Product,
        show: WindowShowState::default(),
    }
}

fn s_observe(
    hwnd: u64,
    _me: &ProcessIdentity,
    _fulls: &[Rect],
    _tokens: &mut super::super::TokenMap,
) -> Result<super::super::ObservedWindow, super::ObserveError> {
    // Mid-call target departure analogue: the scripted failure sequence
    // decides per observation, so a recheck read can fail after the gate.
    if let Some(fail) = S_OBSERVE_FAIL_SEQ.with(|seq| {
        let mut seq = seq.borrow_mut();
        match seq.first() {
            Some((front_hwnd, _)) if *front_hwnd == hwnd => Some(seq.remove(0).1),
            _ => None,
        }
    }) && fail
    {
        return Err(super::ObserveError::Unknown);
    }
    // Production contract: the visible reader rejects hidden windows as
    // Unknown (see `observe_window` line 950), so the scripted lane must
    // too. Prior fakes returned hidden entries here and masked the
    // self-hidden departure veto.
    if !S_VISIBLE.with(|m| m.borrow().contains(&hwnd)) {
        return Err(super::ObserveError::Unknown);
    }
    S_OBSERVE
        .with(|m| m.borrow().get(&hwnd).cloned())
        .ok_or(super::ObserveError::Unknown)
}

fn s_observe_hidden(
    hwnd: u64,
    _me: &ProcessIdentity,
    _fulls: &[Rect],
    _tokens: &mut super::super::TokenMap,
) -> Result<super::super::ObservedWindow, super::ObserveError> {
    let visible = S_VISIBLE.with(|m| m.borrow().contains(&hwnd));
    let mut row = S_OBSERVE
        .with(|m| m.borrow().get(&hwnd).cloned())
        .ok_or(super::ObserveError::Unknown)?;
    row.facts.visible = visible;
    Ok(row)
}

fn s_dpi(hwnd: u64) -> Option<u32> {
    S_DPI.with(|m| m.borrow().get(&hwnd).copied())
}

fn scripted() -> NativePrimitives {
    NativePrimitives {
        observe: s_observe,
        window_pid: |hwnd| {
            if let Some(pid) = S_PID_SEQ.with(|seq| {
                let mut seq = seq.borrow_mut();
                match seq.first() {
                    Some((front_hwnd, _)) if *front_hwnd == hwnd => Some(seq.remove(0).1),
                    _ => None,
                }
            }) {
                return pid;
            }
            S_PID.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(0))
        },
        shell_window: || {
            S_SHELL_SEQ.with(|seq| {
                let mut seq = seq.borrow_mut();
                if seq.is_empty() {
                    S_SHELL.with(|m| *m.borrow())
                } else {
                    seq.remove(0)
                }
            })
        },
        system_shell_path: || {
            S_SYS_SEQ.with(|seq| {
                let mut seq = seq.borrow_mut();
                if seq.is_empty() {
                    S_SYSTEM_SHELL.with(|m| m.borrow().clone())
                } else {
                    seq.remove(0)
                }
            })
        },
        is_visible: |hwnd| S_VISIBLE.with(|m| m.borrow().contains(&hwnd)),
        is_iconic: |hwnd| S_ICONIC.with(|m| m.borrow().contains(&hwnd)),
        set_outer: |hwnd, outer| {
            S_SET_CALLS.with(|m| m.borrow_mut().push((hwnd, outer)));
            S_SET_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
        },
        foreground: || {
            S_FG_CALLS.with(|m| {
                let seen = *m.borrow();
                *m.borrow_mut() = seen.saturating_add(1);
            });
            // Scripted sequence: a test can move the foreground mid-call
            // (gate-time sample versus the later recheck).
            S_FG_SEQ.with(|seq| {
                let mut seq = seq.borrow_mut();
                if seq.is_empty() {
                    S_FG.with(|m| *m.borrow())
                } else {
                    seq.remove(0)
                }
            })
        },
        focus: |hwnd| {
            let accepted = S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true));
            // A real accepted activation lands the foreground (the
            // production setter is followed by a managed-foreground read).
            // Tests that model the accepted-but-unlanded window override
            // `prims.focus` explicitly instead of relying on this default.
            if accepted {
                S_FG.with(|m| *m.borrow_mut() = hwnd);
            }
            accepted
        },
        member_tag: |hwnd| S_TAG.with(|m| m.borrow().get(&hwnd).cloned()),
        hook_pending: || {
            S_HOOK_SEQ.with(|seq| {
                let mut seq = seq.borrow_mut();
                if seq.is_empty() {
                    S_HOOK.with(|m| *m.borrow())
                } else {
                    seq.remove(0)
                }
            })
        },
        read_cursor: || S_CURSOR.with(|m| *m.borrow()),
        warp_cursor: |x, y| {
            S_WARP_CALLS.with(|m| m.borrow_mut().push((x, y)));
            if S_FAIL_WARP.with(|m| *m.borrow()) {
                return false;
            }
            S_CURSOR.with(|m| *m.borrow_mut() = Some((x, y)));
            true
        },
        dpi: s_dpi,
        process_identity: |hwnd| {
            if let Some(hit) = S_IDENT_SEQ.with(|seq| {
                let mut seq = seq.borrow_mut();
                match seq.first() {
                    Some((front_hwnd, _)) if *front_hwnd == hwnd => Some(seq.remove(0).1),
                    _ => None,
                }
            }) {
                return hit;
            }
            S_IDENT.with(|m| m.borrow().get(&hwnd).cloned())
        },
        read_topmost: |hwnd| {
            S_OBSERVE.with(|m| {
                m.borrow()
                    .get(&hwnd)
                    .map_or(Some(false), |w| Some(w.facts.topmost))
            })
        },
        set_topmost: |hwnd, top| {
            S_TOPMOST_CALLS.with(|m| m.borrow_mut().push((hwnd, top)));
            false
        },
        admit: |hwnd, _me, _expected, _tag, _topmost| {
            S_ADMIT_CALLS.with(|m| m.borrow_mut().push(hwnd));
            S_ADMIT.with(|m| {
                m.borrow()
                    .get(&hwnd)
                    .cloned()
                    .unwrap_or(Err(AdmitOutcome::Refused))
            })
        },
        hide_claim: |_store, _me, claim, _dir, _sink| {
            S_HIDE.with(|m| {
                m.borrow()
                    .get(&claim.hwnd)
                    .cloned()
                    .unwrap_or(Err("refused: scripted".to_owned()))
            })
        },
        reveal_claim: |_store, _me, claim, _min, _sink| {
            S_REVEAL.with(|m| {
                m.borrow()
                    .get(&claim.hwnd)
                    .cloned()
                    .unwrap_or(Err("refused: scripted".to_owned()))
            })
        },
        hide_claim_na: |_store, _me, claim, _dir, _sink| {
            S_HIDE.with(|m| {
                m.borrow()
                    .get(&claim.hwnd)
                    .cloned()
                    .unwrap_or(Err("refused: scripted".to_owned()))
            })
        },
        reveal_claim_na: |_store, _me, claim, _min, _sink| {
            S_REVEAL.with(|m| {
                m.borrow()
                    .get(&claim.hwnd)
                    .cloned()
                    .unwrap_or(Err("refused: scripted".to_owned()))
            })
        },
        move_size: |hwnd| {
            // Scripted sequence: a test can start a modal loop on the
            // recheck read after the gate's own probe passed.
            if let Some(hit) = S_MOVE_SIZE_SEQ.with(|seq| {
                let mut seq = seq.borrow_mut();
                match seq.first() {
                    Some((front_hwnd, _)) if *front_hwnd == hwnd => Some(seq.remove(0).1),
                    _ => None,
                }
            }) {
                return hit;
            }
            S_MOVE_SIZE.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(Some(false)))
        },
        observe_hidden: s_observe_hidden,
    }
}

struct Env {
    state: super::super::TileLoop,
    me: ProcessIdentity,
    fulls: Vec<Rect>,
    store: LedgerStore,
    dir: std::path::PathBuf,
}

fn env_with(base_hwnd: u64) -> Env {
    static ENV_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    reset_script();
    // Scripted fixtures exercise the durable marker lane offline: the base
    // HWND owns marker slots while every other native read stays with the
    // scripted primitives (production never registers).
    crate::product_hide::sys::fake::clear_marks();
    crate::product_hide::sys::fake::register_marks(base_hwnd);
    let mut state = test_state();
    state.ensure_device(DEV1);
    // One directory per environment, not per base HWND: several tests share
    // a fixture HWND, and parallel `LedgerStore` opens on the same directory
    // would contend on its lock.
    let seq = ENV_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!(
        "omnitiler-world-native-{}-{base_hwnd}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&tmp).expect("temp dir");
    let store = LedgerStore::open(&tmp).expect("ledger temp dir");
    let me = ProcessIdentity {
        pid: 1,
        process_creation: "owner-1".to_owned(),
        user_sid: "S-1-5-21-1000".to_owned(),
        session_id: 1,
        exe_path: "C:\\Owner\\owner.exe".to_owned(),
    };
    Env {
        state,
        me,
        fulls: vec![rect(0, 0, 1920, 1080)],
        store,
        dir: tmp,
    }
}

fn admit_member(env: &mut Env, key: &WindowKey, ws: &str, token: &str, _hidden: bool) {
    let out = env.state.output_token(DEV1);
    env.state
        .member_tokens
        .insert(key.clone(), token.to_owned());
    env.state
        .member_tags
        .insert(key.clone(), "member-tag-1".to_owned());
    env.state
        .member_identity
        .insert(key.clone(), identity_of(key));
    env.state
        .applied_homing
        .insert(token.to_owned(), (out, ws.to_owned()));
}

/// Assemble the production actuator over disjoint owner borrows: the exact
/// split the runtime tick will use (`&mut` caches beside shared tables).
/// Desired core targets derive from the test's applied proven maps plus an
/// optional view override; proven receipts come from the retained maps.
fn assemble<'e>(env: &'e mut Env, prims: NativePrimitives) -> LiveNative<'e> {
    assemble_with_views(env, prims, None)
}

fn assemble_with_views<'e>(
    env: &'e mut Env,
    prims: NativePrimitives,
    view_override: Option<(String, String)>,
) -> LiveNative<'e> {
    let mut desired_views: HashMap<String, String> = env.state.applied_views.clone();
    if let Some((out, view)) = view_override {
        desired_views.insert(out, view);
    }
    // Desired homing mirrors proven for these offline rigs (view switches
    // do not re-home); cross-output move tests override via applied maps.
    let desired_homing = env.state.applied_homing.clone();
    let mut rings: HashMap<String, Vec<String>> = HashMap::new();
    for (out, _home) in env.state.applied_homing.values() {
        rings.entry(out.clone()).or_default();
    }
    for (out, view) in desired_views.iter() {
        rings.entry(out.clone()).or_default();
        let ring = rings.get_mut(out).expect("ring");
        if !ring.contains(view) {
            ring.push(view.clone());
        }
    }
    for home in desired_homing.values() {
        let ring = rings.entry(home.0.clone()).or_default();
        if !ring.contains(&home.1) {
            ring.push(home.1.clone());
        }
    }
    let proven_homing = env.state.applied_homing.clone();
    let proven_views = env.state.applied_views.clone();
    let areas = vec![super::super::MonitorArea {
        device: DEV1.to_owned(),
        work: rect(0, 0, 1920, 1040),
        full: rect(0, 0, 1920, 1080),
        dpi: 96,
    }];
    LiveNative::assemble(
        &env.me,
        &env.fulls,
        &env.state.output_tokens,
        desired_homing,
        rings,
        desired_views,
        HashMap::new(),
        areas,
        proven_homing,
        proven_views,
        &env.state.member_tokens,
        &env.state.member_tags,
        &env.state.member_identity,
        &mut env.state.hidden_claims,
        &env.state.intent_snapshot,
        &env.state.scope,
        &env.state.scope_hosts,
        &env.store,
        &env.dir,
        &env.state.active,
        prims,
    )
}

fn script_live(key: &WindowKey, token: &str, vis: Rect, facts: WindowFacts) {
    S_OBSERVE.with(|m| {
        m.borrow_mut()
            .insert(key.hwnd, observed_for(key, token, vis, facts))
    });
    // The claim lane's lightweight read is its own native read: it survives a
    // later frame-read failure (`S_OBSERVE` removal), so script it here.
    S_HIDDEN_READ.with(|m| {
        m.borrow_mut().insert(
            key.hwnd,
            HiddenClaimRead {
                visible: false,
                cloaked: facts.cloaked,
                owned: facts.owned,
                tool_window: facts.tool_window,
                topmost: facts.topmost,
                dialog: facts.dialog,
            },
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(key.hwnd, key.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(key.hwnd));
    S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
    S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(key)));
    S_REVEAL.with(|m| m.borrow_mut().insert(key.hwnd, Ok(Revealed::Shown)));
}

fn reply_shell(
    obs: u64,
    rev: u64,
    scopes: &[(&str, &str)],
) -> tiler_core::world_report::WorldReplyV4 {
    tiler_core::world_report::WorldReplyV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: ADAPTER.to_owned(),
        core_generation: GENERATION.to_owned(),
        request_id: "req-1".to_owned(),
        based_on_observation_seq: obs,
        state_revision: rev,
        ready: true,
        command_consumed: false,
        scopes: scopes
            .iter()
            .map(|(out, ws)| ScopeStatus {
                scope: tiler_core::world_report::AuthorityScope::Workspace {
                    output: tiler_core::directional::OutputId(out.to_string()),
                    workspace: tiler_core::directional::WorkspaceId(ws.to_string()),
                },
                authority: Auth::Controlled,
            })
            .collect(),
        workspaces: Vec::new(),
        outputs: Vec::new(),
        windows: Vec::new(),
        transfers: Vec::new(),
        focus_request: None,
        drag_preview: None,
        gesture_settled: None,
        operation_settled: Vec::new(),
        native_creations: Vec::new(),
        warp_request: None,
        presentation: tiler_core::world_report::WorldPresentationV4 {
            foreground: String::new(),
            rev: 0,
            suspended_output: None,
            border: tiler_core::world_report::BorderPresentationV4 {
                visible: false,
                reason: Some(tiler_core::world_report::BorderHideReasonV4::NoTarget),
                subject: None,
                outsets: None,
                width: None,
                radius: None,
                witness: None,
            },
            underlay: tiler_core::world_presentation::PresentationUnderlay::default(),
            pager: Vec::new(),
        },
        intent_desired: Vec::new(),
        switch_settled: Vec::new(),
        diagnostics: Vec::new(),
    }
}

fn float_row(out: &str, ws: &str, token: &str, target: Rect, op: &str) -> WindowDesire {
    WindowDesire {
        lifetime: WindowId(token.to_owned()),
        output: OutputId(out.to_owned()),
        workspace: ws.to_owned(),
        allocation: None,
        effective_frame: Some(target),
        frame_authority: Auth::Untouched,
        membership_authority: Auth::Untouched,
        floating: true,
        float_origin: None,
        frame_operation: Some(op.to_owned()),
        command_seq: None,
        visibility: None,
        visibility_authority: Auth::Untouched,
        state: Vec::new(),
    }
}

fn convert(env: &Env, observed: &[super::super::ObservedWindow]) -> (HostDiff, FreshHost) {
    let hidden_reads = scripted_hidden_reads(&env.state, observed);
    let mut inputs = env.state.inputs();
    inputs.hidden_reads = Some(&hidden_reads);
    let captured = capture_world(&inputs, Some(observed), &[], &one_area(), 1001);
    assert!(captured.inventory_complete);
    let fresh = FreshHost::from_sources(&inputs, observed, &[], &captured);
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = 7;
    (diff, fresh)
}

fn one_area() -> Vec<super::super::MonitorArea> {
    vec![super::super::MonitorArea {
        device: DEV1.to_owned(),
        work: rect(0, 0, 1920, 1040),
        full: rect(0, 0, 1920, 1080),
        dpi: 96,
    }]
}

// ---------------------------------------------------------------------------
// Positive production proof: scripted `NativePrimitives` over the real
// `LiveNative` actuator plus real `WorldOwner`/`HostDiff` sequencing.
//
// Every rig below drives the exact production flow (capture, sequence,
// deliver, diff-apply, receipt, merge, ack) with a simulated desktop:
// `set_outer` physically moves the observed frame through the measured
// DWM insets, hide/reveal flip live visibility, and the setter may lie.
// FakeNative is never the oracle here: arrivals prove only through
// fresh frame plus visibility plus full identity reads.
// ---------------------------------------------------------------------------

/// `set_outer` that behaves like the desktop: an accepted write moves the
/// observed visible frame to the target (outer converted back through the
/// measured insets). A lying setter is simulated by using the base
/// `scripted()` override instead, which records the call but never moves.
fn s_set_outer_moving(hwnd: u64, outer: Rect) -> bool {
    S_SET_CALLS.with(|m| m.borrow_mut().push((hwnd, outer)));
    if !S_SET_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true)) {
        return false;
    }
    let vis = Rect {
        x: outer.x + 8,
        y: outer.y + 8,
        w: outer.w - 16,
        h: outer.h - 16,
    };
    S_OBSERVE.with(|m| {
        if let Some(w) = m.borrow_mut().get_mut(&hwnd) {
            w.visible = vis;
            w.outer = outer;
            w.insets = FrameInsets::measure(outer, vis);
        }
    });
    true
}

fn s_hide_conceal(
    store: &LedgerStore,
    me: &ProcessIdentity,
    claim: &WindowIdentity,
    dir: &Path,
    _sink: Option<&mut crate::product_hide::sys::VisibilityPostTrace>,
) -> Result<WindowIdentity, String> {
    let result = S_HIDE.with(|m| {
        m.borrow()
            .get(&claim.hwnd)
            .cloned()
            .unwrap_or(Err("refused: scripted".to_owned()))
    });
    if result.is_ok() {
        S_VISIBLE.with(|m| m.borrow_mut().remove(&claim.hwnd));
    }
    let _ = (store, me, dir);
    result
}

fn s_reveal_show(
    store: &LedgerStore,
    me: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
    _sink: Option<&mut crate::product_hide::sys::VisibilityPostTrace>,
) -> Result<Revealed, String> {
    let result = S_REVEAL.with(|m| {
        m.borrow()
            .get(&claim.hwnd)
            .cloned()
            .unwrap_or(Err("refused: scripted".to_owned()))
    });
    if result.is_ok() {
        S_VISIBLE.with(|m| m.borrow_mut().insert(claim.hwnd));
    }
    let _ = (store, me, minimized);
    result
}

/// Production seam with a live desktop behind it: writes move frames,
/// hide/reveal flip visibility. Refusals and lies still behave per flag.
fn moving_prims() -> NativePrimitives {
    let mut prims = scripted();
    prims.set_outer = s_set_outer_moving;
    prims.hide_claim = s_hide_conceal;
    prims.reveal_claim = s_reveal_show;
    prims.hide_claim_na = s_hide_conceal;
    prims.reveal_claim_na = s_reveal_show;
    prims
}

/// Every admitted live row, with hidden-claim windows reported as hidden
/// facts. Production enumeration reads hidden managed windows through
/// their verified hide claims; omitting them would make their workspace
/// unreadable and hold a return view switch.
fn live_observed_all() -> Vec<super::super::ObservedWindow> {
    let visible: HashSet<u64> = S_VISIBLE.with(|m| m.borrow().clone());
    let mut out: Vec<super::super::ObservedWindow> = S_OBSERVE.with(|m| {
        m.borrow()
            .values()
            .cloned()
            .map(|mut row| {
                row.facts.visible = visible.contains(&row.hwnd);
                row
            })
            .collect()
    });
    out.sort_by_key(|w| w.hwnd);
    out
}

/// Currently visible live observations (hidden-claim windows read
/// invisible, so they ride no observed row, like the real enumeration).
fn live_visible_observed() -> Vec<super::super::ObservedWindow> {
    let visible: HashSet<u64> = S_VISIBLE.with(|m| m.borrow().clone());
    let mut out: Vec<super::super::ObservedWindow> = S_OBSERVE.with(|m| {
        m.borrow()
            .values()
            .filter(|w| visible.contains(&w.hwnd))
            .cloned()
            .collect()
    });
    out.sort_by_key(|w| w.hwnd);
    out
}

/// Fresh lightweight live reads for every project-suppressed claim without a
/// live observed row, derived from the same scripted native maps the
/// production tick reads natively: shown state from `S_VISIBLE`, cloak and
/// style/owner/class facts from the scripted observation. A claim with no
/// scripted observation yields no read, so capture holds it exactly like a
/// failed production read.
fn scripted_hidden_reads(
    state: &super::super::TileLoop,
    observed: &[super::super::ObservedWindow],
) -> BTreeMap<WindowKey, HiddenClaimRead> {
    let observed_keys: HashSet<WindowKey> = observed
        .iter()
        .map(|w| WindowKey {
            hwnd: w.hwnd,
            pid: w.identity.pid,
            creation: w.identity.process_creation.clone(),
        })
        .collect();
    let visible: HashSet<u64> = S_VISIBLE.with(|m| m.borrow().clone());
    state
        .hidden_claims
        .keys()
        .filter(|key| !observed_keys.contains(*key))
        .filter_map(|key| {
            // The observed row, when present, already carries the same
            // native facts; otherwise the claim read scripted by
            // `script_live` survives an observation-only failure.
            let read = match S_OBSERVE.with(|m| m.borrow().get(&key.hwnd).map(|w| w.facts)) {
                Some(facts) => HiddenClaimRead {
                    visible: visible.contains(&key.hwnd),
                    cloaked: facts.cloaked,
                    owned: facts.owned,
                    tool_window: facts.tool_window,
                    topmost: facts.topmost,
                    dialog: facts.dialog,
                },
                None => {
                    let mut read = S_HIDDEN_READ.with(|m| m.borrow().get(&key.hwnd).copied())?;
                    read.visible = visible.contains(&key.hwnd);
                    read
                }
            };
            Some((key.clone(), read))
        })
        .collect()
}

/// Mechanical admission only: stable token, identity, and lifetime tag.
/// Plants no applied receipts (the first tick must prove them).
fn admit_bare(env: &mut Env, key: &WindowKey, token: &str) {
    env.state
        .member_tokens
        .insert(key.clone(), token.to_owned());
    env.state
        .member_tags
        .insert(key.clone(), "member-tag-1".to_owned());
    env.state
        .member_identity
        .insert(key.clone(), identity_of(key));
    // The production hint pass records known-empty for a successful
    // no-hint read. Fixtures seed that same truth instead of leaving the
    // window unreadable.
    env.state.hint_logged.insert(
        token.to_owned(),
        tiler_core::size_hints::WindowSizeHints::none(),
    );
}

struct LiveTick {
    reply: tiler_core::world_report::WorldReplyV4,
    members: Vec<tiler_core::world_report::MemberAttempt>,
    views: Vec<super::super::world_diff::LogicalViewWrite>,
    /// Sequencer delivery of the produced reply (`accepted`, `duplicate`,
    /// or `command-consumed`): lets tests prove fresh-accepted-only
    /// behavior without re-implementing the dispatch path.
    delivery: &'static str,
}

/// One production tick through the real owner with scripted natives:
/// dispatch, deliver, diff-apply, receipt, merge with independent fresh
/// revalidation, raw attempt staging, and acknowledgement. Mirrors
/// `run_observation_tick`/`run_world_command` with injectable prims.
/// Cursor-absent: every pre-existing caller keeps this shape.
#[allow(clippy::too_many_arguments)]
fn live_tick(
    env: &mut Env,
    owner: &mut WorldOwner,
    observed: &[super::super::ObservedWindow],
    retained: &[super::super::RetainedRow],
    areas: &[super::super::MonitorArea],
    fulls: &[Rect],
    prims: NativePrimitives,
    foreground: u64,
    command: Option<WorldCommand>,
) -> LiveTick {
    live_tick_cursor(
        env, owner, observed, retained, areas, fulls, prims, foreground, command, None,
    )
}

// Deterministic harness monotonic clock: one 1000ms sample per production
// tick, thread-local so parallel tests never share a stamp. Mirrors the
// production one-sample-per-tick contract without wall-clock flakiness;
// transient backoff (500ms base) always expires between ticks here.
thread_local! {
    static LIVE_TICK_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn live_tick_ms() -> u64 {
    LIVE_TICK_MS.with(|slot| {
        let next = slot.get().saturating_add(1000);
        slot.set(next);
        next
    })
}

/// Cursor-carrying sibling of [`live_tick`]: the sampled cursor rides the
/// owner inputs so core cursor-first policy (fresh placement, switch
/// target) resolves exactly like production. Old callers stay on
/// [`live_tick`]; cursor cases use this entry point.
#[allow(clippy::too_many_arguments)]
fn live_tick_cursor(
    env: &mut Env,
    owner: &mut WorldOwner,
    observed: &[super::super::ObservedWindow],
    retained: &[super::super::RetainedRow],
    areas: &[super::super::MonitorArea],
    fulls: &[Rect],
    prims: NativePrimitives,
    foreground: u64,
    command: Option<WorldCommand>,
    cursor: Option<(i32, i32)>,
) -> LiveTick {
    // Production fidelity: the enumeration seam refreshes native z-order
    // before capture. Without it a fixture that adds a window after the
    // first tick keeps the stale order and the newcomer never reaches the
    // report.
    env.state.last_native_order = observed
        .iter()
        .map(|row| WindowKey {
            hwnd: row.hwnd,
            pid: row.identity.pid,
            creation: row.identity.process_creation.clone(),
        })
        .collect();
    // Production fidelity: snapshot last-known frames before dispatch so
    // hidden members keep riding snapshot rectangles (readable domains),
    // exactly like `run_observation_tick`/`run_world_command`.
    super::super::world_tick::snapshot_frames(&mut env.state, observed);
    owner.invalidate();
    // One deterministic monotonic sample for this tick: the report
    // observation time and the stamp for any frame attempt below.
    let tick_ms = live_tick_ms();
    let hidden_reads = scripted_hidden_reads(&env.state, observed);
    let mut inputs = env.state.inputs();
    inputs.cursor = cursor;
    inputs.hidden_reads = Some(&hidden_reads);
    // Production fidelity: the command tick normalizes its foreground read
    // before capture. The scripted observation already carries the same
    // facts, so bind the token directly instead of re-reading native state.
    inputs.presentation_foreground =
        observed
            .iter()
            .find(|row| row.hwnd == foreground)
            .map(
                |row| crate::tiling_sys::world_capture::PresentationForeground {
                    token: row.token.clone(),
                    minimized: row.facts.minimized,
                    maximized: row.facts.maximized,
                    fullscreen: row.facts.captionless_fullscreen,
                    host_hidden: row.facts.cloaked,
                    hidden_workspace: false,
                    frame: Some(row.visible),
                },
            );
    let report = match command {
        None => owner
            .try_dispatch_observation(
                &inputs,
                Some(observed),
                retained,
                areas,
                foreground,
                tick_ms,
            )
            .expect("dispatch observation"),
        Some(cmd) => owner
            .try_dispatch_command(
                &inputs,
                Some(observed),
                retained,
                areas,
                foreground,
                tick_ms,
                cmd,
                None,
            )
            .expect("dispatch command"),
    };
    let (delivery, reply) = match owner.deliver_production(&report) {
        WorldOutcome::Accepted(reply) => ("accepted", reply),
        WorldOutcome::Duplicate(reply) => ("duplicate", reply),
        WorldOutcome::CommandConsumed(reply) => ("command-consumed", reply),
        WorldOutcome::Rejected { kind, message } => panic!("production rejected {kind}: {message}"),
    };
    let mut inputs = env.state.inputs();
    inputs.cursor = cursor;
    inputs.hidden_reads = Some(&hidden_reads);
    let captured = capture_world(&inputs, Some(observed), retained, areas, foreground);
    let fresh = FreshHost::from_sources(&inputs, observed, retained, &captured);
    let (homing, rings, views) = owner.core_projections();
    let mut desired_frames: HashMap<String, Rect> = HashMap::new();
    for row in &reply.windows {
        if !row.floating
            && let Some(target) = row.effective_frame
        {
            desired_frames.insert(row.lifetime.0.clone(), target);
        }
    }
    let mut native = LiveNative::assemble(
        &env.me,
        fulls,
        &env.state.output_tokens,
        homing,
        rings,
        views,
        desired_frames,
        areas.to_vec(),
        env.state.applied_homing.clone(),
        env.state.applied_views.clone(),
        &env.state.member_tokens,
        &env.state.member_tags,
        &env.state.member_identity,
        &mut env.state.hidden_claims,
        &env.state.intent_snapshot,
        &env.state.scope,
        &env.state.scope_hosts,
        &env.store,
        &env.dir,
        &env.state.active,
        prims,
    );
    owner.sync_diff_gate();
    let mut frame_attempts = Vec::new();
    let mut member_attempts = Vec::new();
    let mut view_attempts = Vec::new();
    let _stats = owner.apply_accepted(
        &reply,
        &fresh,
        &mut native,
        &mut frame_attempts,
        &mut member_attempts,
        &mut view_attempts,
        tick_ms,
    );
    let (mut proven_h, mut proven_v) = native.receipt_updates(&reply);
    merge_applied_transfers(
        &reply,
        &member_attempts,
        &view_attempts,
        &fresh,
        &mut native,
        &mut proven_h,
        &mut proven_v,
    );
    drop(native);
    for (token, home) in proven_h {
        env.state.applied_homing.insert(token, home);
    }
    for (output, view) in proven_v {
        env.state.applied_views.insert(output, view);
    }
    for attempt in &member_attempts {
        owner.note_member_attempt(attempt.clone());
    }
    for attempt in &frame_attempts {
        owner.note_frame_attempt(attempt.clone());
    }
    let mut pending = std::mem::take(&mut env.state.pending_closed);
    let (ack, pruned) = owner.ack(&reply, &mut pending);
    env.state.pending_closed = pending;
    for token in pruned {
        env.state.applied_homing.remove(&token);
    }
    match ack {
        AckOutcome::Applied(_) => owner.note_diff_applied(&reply),
        AckOutcome::Stale(_) => {}
        AckOutcome::Ignored { reason } => panic!("ack ignored: {reason}"),
    }
    LiveTick {
        reply,
        members: member_attempts,
        views: view_attempts,
        delivery,
    }
}

/// True when the raw attempts carry post proof at the target for one
/// operation: the native proof the core settles from.
fn applied_of_members(
    members: &[tiler_core::world_report::MemberAttempt],
    views: &[super::super::world_diff::LogicalViewWrite],
    op: &str,
) -> bool {
    members.iter().any(|a| {
        a.operation_id == op
            && ref_workspace(a.post.as_ref()).is_some_and(|ws| ws == a.target_workspace)
    }) || views
        .iter()
        .any(|a| a.operation_id == op && a.post.as_deref() == Some(a.target_workspace.as_str()))
}

fn window_op(reply: &tiler_core::world_report::WorldReplyV4, window: &str) -> String {
    reply
        .transfers
        .iter()
        .find(|t| matches!(&t.kind, TransferKind::Window(w) if w.0 == window))
        .expect("window transfer retained")
        .operation_id
        .clone()
}

fn second_workspace(owner: &WorldOwner, output: &str, current: &str) -> String {
    owner
        .engine()
        .logical_ring(output)
        .into_iter()
        .find(|id| id != current)
        .expect("second workspace")
}

const DEV2: &str = "DEV2";

fn two_output_areas() -> (Vec<super::super::MonitorArea>, Vec<Rect>) {
    let areas = vec![
        super::super::MonitorArea {
            device: DEV1.to_owned(),
            work: rect(0, 0, 1920, 1040),
            full: rect(0, 0, 1920, 1080),
            dpi: 96,
        },
        super::super::MonitorArea {
            device: DEV2.to_owned(),
            work: rect(1920, 0, 1920, 1040),
            full: rect(1920, 0, 1920, 1080),
            dpi: 96,
        },
    ];
    let fulls = vec![rect(0, 0, 1920, 1080), rect(1920, 0, 1920, 1080)];
    (areas, fulls)
}

fn set_calls() -> usize {
    S_SET_CALLS.with(|m| m.borrow().len())
}

/// Hide-commit snapshot seeding shared rig: one tiled member whose cache
/// holds the pre-write slot while the live window already proves the
/// post-write frame.
struct HideSeedRig {
    env: Env,
    leaving: WindowKey,
    out: String,
    ws2: String,
    old: Rect,
    proven: Rect,
}

fn hide_seed_rig(base_hwnd: u64) -> HideSeedRig {
    let mut env = env_with(base_hwnd);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    let leaving = win_key(base_hwnd, 2201, "proc-71");
    admit_member(&mut env, &leaving, &ws1, "w1", false);
    let old = rect(0, 0, 800, 600);
    let proven = rect(0, 0, 1024, 640);
    // Pre-write slot, frozen by the observation tick before the write.
    env.state.member_rects.insert("w1".to_owned(), old);
    // The live window proves the post-write frame (accepted setter with an
    // exact readback on the previous pass).
    script_live(&leaving, "w1", proven, plain_facts());
    S_ADMIT.with(|m| {
        m.borrow_mut().insert(
            leaving.hwnd,
            Ok(script_claim(leaving.hwnd, &identity_of(&leaving))),
        )
    });
    // The scripted hide post returns an association-valid claim so capture
    // can ride the snapshot instead of holding on the claim.
    S_HIDE.with(|m| {
        m.borrow_mut().insert(
            leaving.hwnd,
            Ok(valid_claim(leaving.hwnd, &identity_of(&leaving))),
        )
    });
    HideSeedRig {
        env,
        leaving,
        out,
        ws2,
        old,
        proven,
    }
}

fn seed_test_areas() -> Vec<super::super::MonitorArea> {
    vec![super::super::MonitorArea {
        device: DEV1.to_owned(),
        work: rect(0, 0, 1920, 1040),
        full: rect(0, 0, 1920, 1080),
        dpi: 96,
    }]
}

/// Production lane routing mirrored from the owner tick drain: one seed
/// lands in the tile/float cache under the same lane row assembly uses.
fn drain_seeds(state: &mut super::super::TileLoop, seeds: Vec<(WindowKey, Rect)>) {
    let storage = &state.intent_snapshot;
    let fixed_auto_seen = &state.fixed_auto_seen;
    let born_first_exit = &state.born_first_exit;
    let born_fullscreen = &state.born_fullscreen;
    super::apply_hidden_seeds(
        seeds,
        &state.member_tokens,
        &mut state.member_rects,
        &mut state.float_rects,
        |key| {
            let row = storage.get(key);
            crate::native_guards::hidden_snapshot_uses_float(
                row.is_some_and(|s| s.sticky_prior.is_some()),
                fixed_auto_seen.contains(key),
                born_first_exit.contains(key),
                row.and_then(|s| s.float),
                born_fullscreen.contains(key),
            )
        },
    );
}

fn hidden_fact_rect(env: &Env, areas: &[super::super::MonitorArea]) -> Rect {
    let hidden_reads = scripted_hidden_reads(&env.state, &[]);
    let mut inputs = env.state.inputs();
    inputs.hidden_reads = Some(&hidden_reads);
    let staged = capture_world(&inputs, Some(&[]), &[], areas, 0);
    staged
        .windows
        .iter()
        .find(|f| f.window.0 == "w1")
        .expect("w1 fact")
        .rect
        .expect("hidden snapshot rides a rect")
}

/// Shared rig for the selection-arrival exception tests: a healthy arrival
/// target plus a healthy exact-desktop foreground (readable fullscreen
/// shell, full identity agreement, live shell handle, system Explorer
/// path). Each negative mutates exactly one lane.
fn script_arrival_target(env: &mut Env, key: &WindowKey, token: &str, ws: &str) {
    admit_member(env, key, ws, token, false);
    script_live(key, token, rect(0, 0, 800, 600), plain_facts());
    let out = env.state.output_token(DEV1);
    env.state.applied_views.insert(out, ws.to_owned());
}

fn script_healthy_desktop(desktop: &WindowKey) {
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    fg_facts.shell_kind = crate::tiling::ShellKind::Desktop;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            desktop.hwnd,
            observed_for_with_exe(
                desktop,
                "fg",
                rect(0, 0, 1920, 1080),
                fg_facts,
                "C:\\Windows\\explorer.exe",
            ),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(desktop.hwnd, desktop.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(desktop.hwnd));
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            desktop.hwnd,
            ProcessIdentity {
                pid: desktop.pid,
                process_creation: desktop.creation.clone(),
                user_sid: "S-1-5-21-1000".to_owned(),
                session_id: 1,
                exe_path: "C:\\Windows\\explorer.exe".to_owned(),
            },
        )
    });
    S_SHELL.with(|m| *m.borrow_mut() = desktop.hwnd);
    S_SYSTEM_SHELL.with(|m| *m.borrow_mut() = Some("C:\\Windows\\explorer.exe".to_owned()));
    S_FG.with(|m| *m.borrow_mut() = desktop.hwnd);
}

/// Arrival reply carrying one core-shaped explicit focus effect with a
/// frozen after-shown scope. The caller may clear the scope to model a
/// request without selection provenance.
fn fx_reply(out: &str, ws: &str, id: &str, target: &str) -> tiler_core::world_report::WorldReplyV4 {
    let mut reply = reply_shell(7, 1, &[(out, ws)]);
    reply.focus_request = Some(tiler_core::world_report::FocusRequest {
        id: id.to_owned(),
        target: WindowId(target.to_owned()),
        issued_revision: 1,
        cause: tiler_core::world_report::FocusRequestCause::ExplicitCommand,
        output: OutputId(out.to_owned()),
        workspace: ws.to_owned(),
        cmd_seq: Some(7),
        after_shown: Some(AfterShown {
            op: "op-select".to_owned(),
            obs: 1,
            members: vec![AfterShownMember {
                win: WindowId(target.to_owned()),
                out: OutputId(out.to_owned()),
                ws: ws.to_owned(),
                frame: None,
            }],
            views: vec![AfterShownScope {
                out: OutputId(out.to_owned()),
                ws: ws.to_owned(),
            }],
            selected: vec![AfterShownScope {
                out: OutputId(out.to_owned()),
                ws: ws.to_owned(),
            }],
            departing: Vec::new(),
        }),
    });
    reply
}

/// The adapter's selection provenance is exactly the frozen after-shown
/// scope the core put on the retained request.
fn select_provenance(reply: &tiler_core::world_report::WorldReplyV4) -> bool {
    reply
        .focus_request
        .as_ref()
        .and_then(|request| request.after_shown.as_ref())
        .is_some()
}

/// One provenance-marked arrival dispatch through the production seam.
fn arrival_call(env: &mut Env, provenance: bool, token: &str) -> (Result<bool, ()>, FocusCallDiag) {
    let mut native = assemble(env, scripted());
    native.set_diagnostics_trace(true);
    native.focus_window_traced_selected(token, provenance)
}

#[path = "world_native_composition_tests.rs"]
mod composition;
#[path = "world_native_dpi_tests.rs"]
mod dpi_cases;

#[path = "world_native_cursor_tests.rs"]
mod cursor_cases;

#[path = "world_native_roundtrip_tests.rs"]
mod roundtrip;

#[path = "world_native_diag_tests.rs"]
mod diag_cases;
#[path = "world_native_seam_tests.rs"]
mod seam_cases;
#[path = "world_native_selection_tests.rs"]
mod selection_cases;
