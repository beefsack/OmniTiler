//! Native recovery of a committed fixture claim in a private ledger. This
//! exercises the real window reveal, not the separate CLI owner-death gate.

#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::lifecycle::exe_paths_equal;
use crate::model::{LEDGER_SCHEMA_VERSION, RecoveryLedger};
use crate::native::{HeldProcess, current_identity};
use crate::product_hide::sys::{install_nonce, query_recovery, reveal_product_claim};
use crate::product_hide::{ProductTeardown, product_claim};
use crate::storage::LedgerStore;

const BOUND: Duration = Duration::from_secs(30);
const WINDOW_ID: &str = "hide-proof";

#[derive(Deserialize)]
struct Announcement {
    socket: String,
    nonce: String,
    pid: u32,
}

/// Exact-child fixture server plus test-owned temp root. Drop kills and
/// waits the child, then removes the root (also on panic paths).
struct Fixture {
    child: Child,
    exe: PathBuf,
    socket: String,
    nonce: String,
    root: PathBuf,
}

impl Fixture {
    fn launch(exe: &Path) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "omnitiler-fixture-lifecycle-{}-{nanos:x}",
            std::process::id()
        ));
        std::fs::create_dir(&root).expect("create private test root");
        let child = Command::new(exe)
            .arg("serve")
            .arg("--dir")
            .arg(root.join("fixture"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| {
                let _ = std::fs::remove_dir_all(&root);
                panic!("spawn fixture serve {}: {e}", exe.display());
            });
        let pid = child.id();
        let mut fixture = Self {
            child,
            exe: exe.to_path_buf(),
            socket: String::new(),
            nonce: String::new(),
            root,
        };
        let stdout = fixture.child.stdout.take().expect("fixture stdout piped");
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(stdout).read_line(&mut line);
            let _ = tx.send(line);
        });
        let line = rx
            .recv_timeout(BOUND)
            .expect("fixture announcement within bound");
        let ann: Announcement = serde_json::from_str(line.trim()).expect("announcement JSON");
        assert!(
            ann.pid == pid && ann.socket.starts_with("\\\\.\\pipe\\") && ann.nonce.len() == 64,
            "announcement must name the launched child on a private pipe with nonce"
        );
        fixture.socket = ann.socket;
        fixture.nonce = ann.nonce;
        fixture
    }

    /// One request via the fixture exe's own `send` client (nonce from
    /// child env, never payload/argv), bounded like the win-probe send.
    fn send(&self, payload: Value) -> Value {
        let mut client = Command::new(&self.exe)
            .arg("send")
            .arg("--socket")
            .arg(&self.socket)
            .env("TILER_LIVE_FIXTURE_NONCE", &self.nonce)
            .arg(payload.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn fixture send");
        // Drain the reply while the client writes it; a snapshot can be
        // larger than the subprocess pipe buffer.
        let mut stdout = client.stdout.take().expect("send stdout piped");
        let read = std::thread::spawn(move || {
            let mut out = String::new();
            stdout.read_to_string(&mut out).expect("read fixture reply");
            out
        });
        let status = wait_child(&mut client).expect("fixture send within bound");
        let out = read.join().expect("read fixture send output");
        assert!(status.success(), "fixture send failed: {out}");
        let line = out
            .lines()
            .find(|l| !l.trim().is_empty())
            .expect("reply line");
        let value: Value = serde_json::from_str(line).expect("reply JSON");
        assert_eq!(value["ok"], json!(true), "fixture request refused: {value}");
        value
    }

    fn shutdown(&mut self) {
        self.send(json!({"v": 1, "request_id": "shutdown", "op": "shutdown"}));
        let status = wait_child(&mut self.child).expect("fixture shutdown within bound");
        assert!(status.success(), "fixture shutdown failed: {status}");
    }
}

fn wait_child(child: &mut Child) -> Option<ExitStatus> {
    let deadline = Instant::now() + BOUND;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn fixture_exe() -> PathBuf {
    let raw = std::env::var("TILER_LIVE_FIXTURE_EXE")
        .expect("set TILER_LIVE_FIXTURE_EXE to the exact built tiler-live-fixture.exe");
    let path = PathBuf::from(raw.trim());
    assert!(path.is_absolute(), "fixture exe path must be absolute");
    assert!(
        path.file_name().and_then(|n| n.to_str()) == Some("tiler-live-fixture.exe")
            && path.is_file(),
        "fixture exe must be an existing tiler-live-fixture.exe: {}",
        path.display()
    );
    path
}

/// Raw HWND from the pipe snapshot's `native_handle` token (same parse
/// as fixture win-probe); proven natively before any write.
fn hwnd_of(snapshot: &Value) -> u64 {
    let handle = snapshot["native_handle"]
        .as_str()
        .expect("snapshot native_handle");
    let pos = handle.find("hwnd").expect("native_handle hwnd token");
    let digits: String = handle[pos..]
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let hwnd: u64 = digits.parse().expect("native_handle hwnd numeric");
    assert_ne!(hwnd, 0);
    hwnd
}

fn rect(hwnd: u64) -> (i32, i32, i32, i32) {
    let r = crate::ffi::dpi::with_pm_v2(|| crate::ffi::window_rect(hwnd))
        .expect("PMv2 rect context")
        .expect("window rect readable");
    (r.left, r.top, r.right, r.bottom)
}

#[test]
#[ignore = "live Windows fixture proof: set TILER_LIVE_FIXTURE_EXE to the exact built tiler-live-fixture.exe"]
fn hidden_fixture_window_revealed() {
    let exe = fixture_exe();
    assert!(crate::lifecycle::is_medium_rid(
        crate::native::current_integrity_level().expect("current test integrity")
    ));
    let mut fixture = Fixture::launch(&exe);
    let pid = fixture.child.id();
    let owner = current_identity().expect("current test identity");
    let store = LedgerStore::open(&fixture.root.join("ledger")).expect("open private ledger");

    let spawn = fixture.send(json!({
        "v": 1, "request_id": "spawn-proof", "op": "spawn",
        "windows": [{"id": WINDOW_ID, "size_px": [640, 480], "visible": true}],
    }));
    let snap = &spawn["result"]["windows"][0]["snapshot"];
    assert_eq!(snap["pid"].as_u64(), Some(u64::from(pid)));
    let hwnd = hwnd_of(snap);

    // Settle: pipe snapshot, native pid and visibility agree on the
    // same HWND, and the native rect repeats on consecutive polls.
    let deadline = Instant::now() + BOUND;
    let mut previous_rect = None;
    let original_rect = loop {
        let reply = fixture.send(json!({
            "v": 1, "request_id": "get-proof", "op": "get", "ids": [WINDOW_ID],
        }));
        let snap = &reply["result"]["windows"][0]["snapshot"];
        if snap["observed"]["visible"] == json!(true)
            && hwnd_of(snap) == hwnd
            && crate::ffi::window_pid(hwnd) == pid
            && crate::ffi::is_visible(hwnd)
        {
            let current = rect(hwnd);
            if previous_rect == Some(current) {
                break current;
            }
            previous_rect = Some(current);
        }
        assert!(
            Instant::now() < deadline,
            "fixture window did not settle visible"
        );
        std::thread::sleep(Duration::from_millis(100));
    };

    // Required identity, compared once before writes: full live
    // process identity of the fixture pid, exact exe, same SID/session
    // as the private ledger owner (the test process).
    let identity = HeldProcess::open(pid)
        .expect("open fixture process")
        .identity()
        .expect("read fixture identity");
    assert!(
        exe_paths_equal(&exe.to_string_lossy(), &identity.exe_path),
        "fixture exe mismatch: {identity:?}"
    );
    assert!(identity.user_sid == owner.user_sid && identity.session_id == owner.session_id);
    let pre = query_recovery(hwnd, &owner).expect("pre-write product read");
    assert!(pre.process == identity && pre.visible && pre.nonce.is_none());

    // Product nonce; claim committed to the private ledger before hide.
    let tag = install_nonce(hwnd, owner.pid).expect("install product nonce");
    let claim = product_claim(hwnd, identity.clone(), tag.clone());
    store
        .commit(&RecoveryLedger {
            v: LEDGER_SCHEMA_VERSION,
            owner: owner.clone(),
            windows: vec![claim.clone()],
            mouse_snap: None,
        })
        .expect("commit private claim before hide");

    // Hide through the fixture's own setter; the product readback
    // (which includes visibility) proves hidden under the exact claim.
    fixture.send(json!({
        "v": 1, "request_id": "hide-proof", "op": "set",
        "ids": [WINDOW_ID], "patch": {"visible": false},
    }));
    let deadline = Instant::now() + BOUND;
    let hidden = loop {
        let back = query_recovery(hwnd, &owner).expect("hidden product read");
        if !back.visible {
            break back;
        }
        assert!(Instant::now() < deadline, "fixture window did not hide");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(hidden.process == identity && hidden.nonce.as_deref() == Some(tag.as_str()));

    let outcome = reveal_product_claim(&store, &owner, &claim).expect("product reveal");
    assert_eq!(outcome, ProductTeardown::Revealed);
    let back = query_recovery(hwnd, &owner).expect("post-reveal product read");
    assert!(
        back.process == identity && back.visible && back.nonce.is_none(),
        "revealed identity/visibility with nonce retired"
    );
    assert_eq!(
        rect(hwnd),
        original_rect,
        "revealed rect must equal pre-hide rect"
    );
    let retired = store
        .committed()
        .expect("read private ledger")
        .is_none_or(|r| r.windows.iter().all(|w| w.hwnd != hwnd));
    assert!(retired, "claim must retire from the private ledger");
    fixture.shutdown();
    assert!(
        !crate::ffi::is_window(hwnd),
        "owned fixture HWND must be gone"
    );
}
