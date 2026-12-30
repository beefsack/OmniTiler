# tiler-live-fixture

Development-only controllable live test windows. One `tiler-live-fixture`
process owns many native windows (winit + softbuffer CPU text); callers drive
them by caller id over versioned JSON-lines on a private local endpoint
(Unix socket on Linux/macOS, owner-restricted named pipe on Windows).

This crate is not product code and is never part of the shipping roots.
Windows agent live tests use this fixture. The macOS probe target remains
for the live legs explicitly bound to it. See the fixture-first rules in the
[KDE](../../docs/live-kwin-testing.md#fixture-first-live-tests),
[Windows](../../docs/live-windows-testing.md#fixture-first-live-tests),
[macOS](../../docs/live-macos-testing.md#fixture-first-live-tests) and
[GNOME](../../docs/live-gnome-testing.md#fixture-first-live-tests) guides.

## Smoke (two terminals, from the repo root after an env restart)

Run everything with `cargo run --locked -p tiler-live-fixture --` from the
repo root. Never assume a `target/` directory: `CARGO_TARGET_DIR` may
redirect build output.
Build without starting windows with `cargo build --locked -p tiler-live-fixture`.
Run headless fixture tests with `cargo test --locked -p tiler-live-fixture`.
On macOS/Windows prefix Cargo commands with `mise exec --`; Linux uses devenv.

```sh
# Terminal 1: start the server in a freshly made private run dir.
RUN_DIR="$(mktemp -d "${XDG_RUNTIME_DIR:-/tmp}/tiler-live-fixture-XXXXXX")"
chmod 700 "$RUN_DIR"
cargo run --locked -p tiler-live-fixture -- serve --dir "$RUN_DIR"
# Prints exactly one JSON line (the only stdout line, the only nonce source):
# {"socket":"$RUN_DIR/fixture.sock","pid":1234,"nonce":"<64 hex>"}
# On Windows the same announcement carries a pipe name
# The JSON-escaped path starts with "\\\\.\\pipe\\".
# `send --socket` accepts the announced value verbatim on both transports.
# On Windows `--dir` is lifecycle/naming compat only (created/removed with
# the run): it is never a filesystem security boundary. The pipe DACL
# (current-user SID plus `SYSTEM`, no remote clients) plus the per-run nonce
# are the Windows security boundary.
```

```sh
# Terminal 2: paste the two announced values when prompted (no polling,
# no shared file race), then drive the windows. All commands run from the
# repo root.
printf 'socket: '; read -r SOCK
printf 'nonce: '; read -r NONCE
run() { TILER_LIVE_FIXTURE_NONCE="$NONCE" cargo run --locked -p tiler-live-fixture -- send --socket "$SOCK" "$@"; }
run '{"v":1,"request_id":"spawn1","op":"spawn","windows":[{"id":"a","size_px":[640,480],"description":"smoke"},{"id":"b","resizable":false,"x11_window_type":"dialog"}]}'
run '{"v":1,"request_id":"get1","op":"get","ids":["a","b"]}'
run '{"v":1,"request_id":"geometry","op":"set","ids":["a"],"patch":{"size_px":[800,600],"min_size_px":[320,240],"max_size_px":[1200,900],"position_outer_px":[100,100],"description":"updated geometry and hints"}}'
run '{"v":1,"request_id":"maximize","op":"set","ids":["a"],"patch":{"mode":"maximized"}}'
run '{"v":1,"request_id":"windowed","op":"set","ids":["a"],"patch":{"mode":"windowed"}}'
run '{"v":1,"request_id":"set1","op":"set","ids":["a"],"patch":{"decorations":false}}'
run '{"v":1,"request_id":"set2","op":"set","ids":["a"],"patch":{"decorations":true,"mode":"borderless_fullscreen"}}'
run '{"v":1,"request_id":"set3","op":"set","ids":["a"],"patch":{"mode":"windowed"}}'
run '{"v":1,"request_id":"list1","op":"list"}'
run '{"v":1,"request_id":"batch1","op":"batch","items":[{"op":"spawn","windows":[{"id":"c"}]},{"op":"set","ids":["c"],"patch":{"size_px":[800,600]}},{"op":"get","ids":["a","c"]}]}'
# Subscription plus the mutations it observes in ONE connection: subscribe,
# spawn/close window "d" (one created + one closed event), unsubscribe and a
# final list on the same connection, expecting exactly those 2 events.
# A separate invocation would be a separate connection, where unsubscribe
# tests nothing.
run --events 2 \
  '{"v":1,"request_id":"sub1","op":"subscribe","events":["created","closed"]}' \
  '{"v":1,"request_id":"spawn2","op":"spawn","windows":[{"id":"d"}]}' \
  '{"v":1,"request_id":"close2","op":"close","ids":["d"]}' \
  '{"v":1,"request_id":"unsub1","op":"unsubscribe"}' \
  '{"v":1,"request_id":"list2","op":"list"}'
run '{"v":1,"request_id":"minimize","op":"set","ids":["b"],"patch":{"mode":"minimized"}}'
run '{"v":1,"request_id":"restore","op":"set","ids":["b"],"patch":{"mode":"windowed"}}'
run '{"v":1,"request_id":"close3","op":"close","ids":["b","c"]}'
run '{"v":1,"request_id":"bye","op":"shutdown"}'
# Terminal 1 exits 0 after closing its windows and removing its own socket.
# Terminal 1: remove the now-empty directory created by mktemp.
# rmdir "$RUN_DIR"
```

### Windows PowerShell start

```powershell
# Terminal 1: start the server (default run dir; no --dir needed).
mise exec -- cargo run --locked -p tiler-live-fixture -- serve
# Terminal 2: paste the exact announcement from Terminal 1, then drive windows.
$ann = (Read-Host 'Paste announcement JSON') | ConvertFrom-Json
# Single-quote each JSON payload:
function Send-Fixture([string]$Json) {
    $prior = $env:TILER_LIVE_FIXTURE_NONCE
    try {
        $env:TILER_LIVE_FIXTURE_NONCE = $ann.nonce
        mise exec -- cargo run --locked -p tiler-live-fixture -- send --socket $ann.socket $Json
    } finally { $env:TILER_LIVE_FIXTURE_NONCE = $prior }
}
Send-Fixture '{"v":1,"request_id":"spawn1","op":"spawn","windows":[{"id":"a","size_px":[640,480]}]}'
Send-Fixture '{"v":1,"request_id":"get1","op":"get","ids":["a"]}'
Send-Fixture '{"v":1,"request_id":"bye","op":"shutdown"}'
# The pipe endpoint lives in the kernel namespace: no socket file exists.
# With the default run dir there is nothing to delete; with an explicit
# --dir, remove only that run dir afterwards.
```

### Windows live evidence (2026-10-20)

Standalone and fixture-only integrated checks passed on native Windows 11
across two outputs with different scale factors. Fresh native HWND/PID joins,
PMv2 rectangles, DWM frames, visibility and zoom/minimize state corroborated
fixture replies. Runtime changes retained the same HWNDs.

| Operation / field | Observed result |
| --- | --- |
| `spawn`, `get`, `list`, ordered `batch` | Passed with multiple windows on both outputs |
| `subscribe`, `unsubscribe` | One connection received exactly one created and one closed event, then completed its final list |
| Decorations off/on, resizable/fixed, size | Runtime changes passed on both outputs without recreation |
| Min/max size | Accepted on both outputs; native `WM_GETMINMAXINFO` confirmed track limits on one output. Programmatic sizes outside the hints were still honored; these are not resize clamps |
| Maximize/windowed, minimize/restore | Passed on both outputs, independently confirmed by native state and frames |
| Borderless fullscreen/windowed | Native frame covered each monitor and restored; fullscreen `observed.mode` remains unknown (`null`) under the current non-Wayland readback policy |
| Hide/show, focus | Fixture observations agreed with native visibility and foreground HWND |
| Level, cursor, buttons, increments, theme, transparency, attention | Accepted hints/actions; no visual, input-passthrough or user-resize enforcement claim |
| X11-only type/override-redirect, `blur:true` | Unsupported, not Windows fixture defects |
| Compact output / observation deadlines | Resize matched; intentional mismatch timed out with nonzero exit |
| `close`, `shutdown`, exact-process forced exit | Windows and server cleaned; graceful shutdown exited 0 and forced exit removed the named pipe endpoint |

Geometry rules for Windows checks:

- Compare physical coordinates from a PMv2-aware observer. DPI-unaware monitor
  metrics can be virtualized while another rectangle is physical; this can
  falsely suggest oversized fullscreen windows. Distinguish client size, outer
  bounds and DWM visible frames (including invisible resize borders).
- A cross-DPI move can preserve logical size and change physical client size.
  Place the window on the target output, then set `size_px` and wait for the
  observed physical size when exact staging matters.
- Runtime decoration toggles changed client/DWM frame geometry reversibly
  without changing `GWL_STYLE` bits. Style bits alone do not prove decorations.
- Native enumeration includes auxiliary winit/IME windows in the fixture
  process. Join caller IDs and the run-tagged sentinel titles to HWNDs rather
  than treating every window of the PID as a fixture test window.

Integrated checks used `--scope-exe tiler-live-fixture.exe`. Four fixture
windows tiled across both outputs; exact-owner directional focus and move
worked on each output, cross-output send/follow returned the subject, and
workspace send/select roundtrips hid and revealed members on each output.
Serial CLI dispatches were joined to production outcomes and independent
frames/visibility/foreground, not treated as completion on queue acceptance.
The managed-token roster joined to fixture HWNDs; protected window geometry
stayed unchanged. Stop/restore released the hook, preserved settings and left
no owner, fixture process, recovery ledger or pending control requests.

Native fixture tests (119), strict all-target clippy and workspace fmt passed.
No fixture code defect was found. Exclusive fullscreen/display-mode changes
and physical input acceptance were not exercised. See the
[first-use record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-live-fixture-first-use.md).

### Windows Raw Input and focus evidence (2026-12-11)

Native fixture-only checks used stock gaps and explicitly enabled
focus-follows-cursor (off by default). Windows fixture focus and initial
fullscreen no longer use winit's synthetic Alt priming path. Background
directional CLI hops landed between owned fixture windows without opening
Start or taking the owner's Alt-mask path. Native foreground readback, not
queue acceptance, proved the hops. This was not an elevated API audit.

- Idle owner waits were about 0.5/s. Guarded injected motion advanced the
  Raw Input witness and drove focus across fixture windows. A cursor warp
  alone did not focus the other window; subsequent motion recoupled focus
  after a CLI refocus. Slow-sweep wait rates varied between 4.31 and
  6.23/s (5.0/s target).
- A guarded burst accepted 1,500 injected moves in 0.94 s. Owner waits
  reached 395.8/s across the enclosing 2.0 s trace interval. A separate
  instrumented burst of 250 moves delivered 250 null-HWND `OBJID_CURSOR`
  location callbacks and 139 filtered message wakes; the Raw Input
  notification wake counter did not advance in that interval. The old
  owner-thread WinEvent hook received those callbacks before filtering.
- A borderless fixture outside the owner's managed scope triggered
  fullscreen suspension. Four verified moves of another fixture window
  stayed below 2.0 owner waits/s in two runs, with a null pointer witness
  in fresh suspended reports. A short guarded motion burst inside the cover
  lacked a separate wait-rate sample. Returning the cover to windowed mode
  resumed the owner and subsequent motion advanced the re-armed witness.
  Silence from the registration diagnostics did not prove deregistration.
- Native taskbar auto-hide toggles refreshed pager facts. Fixture and owner
  processes stopped cleanly; settings, auto-hide and Mouse Snap readbacks
  matched their preimages and no recovery markers remained.

These were synthetic, scoped tests, not physical 1000 Hz, shortcut or
gaming sign-off. They did not establish gap re-entry, physical border-jitter
feel, Explorer-restart recovery or the elevated G1-B audit.

### Windows LOCATIONCHANGE wake fix (2026-12-11)

In an isolated native test, the global hook saw 29 null-HWND `OBJID_CURSOR`
callbacks on each pointer sweep. The PID-scoped hook saw all 29 when the
pointer was over a scoped fixture, whether foreground was another PID, the
scoped window, or the same window in borderless fullscreen. Crossing only
the unscoped fixture produced zero scoped callbacks. No window or other
object callbacks occurred during those sweeps; moving and restoring a
scoped window produced two `OBJID_WINDOW` callbacks on each hook.

The location-only hook now filters non-window events off the tiling owner
and signals it only for real window locations. In guarded fixture-only
tests with a trace build, measured owner waits per second were:

| Stimulus | Before | After, FFC off | After, FFC on |
| --- | ---: | ---: | ---: |
| 25 s idle | ~0.5 | ≤1.16 | ≤1.00 |
| Slow sweep | 4.31–6.23 | ≤1.66 | ≤1.66 |
| 1,500-move burst | 395.8 | 0.50 | ≤1.75 |

The default burst was fully inside a quiet 2.007-second trace interval:
one deadline wait, no message or notification waits, and no location
or apply events. Fixture boundary work inflated other burst samples; the
quiet interval used no fixture command or geometry nudge. In a separate
512-move synthetic burst inside the fullscreen cover, the only owner
wakes in the enclosing sample were two fixture boundary notifications.

Outside moves on a managed fixture reconciled to the prior native frame.
An unscoped foreground fixture entered and exited borderless fullscreen
in place without changing HWND or losing foreground; it triggered both
suspend and resume. Window-location notifications still reached the
owner during suspension with delivery snapshots skipped. The fixtures and
owner stopped cleanly and the settings matched their preimage.

After the bounded-drain fix, 96 guarded cursor moves with focus-follows-cursor
off produced no owner location or Raw Input wakes. The owner recorded 8 waits
in 6.022 s (1.33/s), including two notifications and an unrelated
window-destroy/taskbar wake, so this is not comparable to the quiet burst above.
A subsequent single fixture move produced a location edge for that fixture
token in the first post-move trace row, followed by owner observation without
further input. Native readbacks matched the original frame but did not catch
the displacement or measure restoration time.
A repeat stopped before input because the notification pairs recurred about
every eight seconds and the required quiet interval did not occur.

The G3 sweep limit is owner-level; the steady-state G3 limit is
process-level. The named Raw Input helper had 0 idle, 24 slow-sweep and
207 short-burst context switches/s before the fix with FFC enabled (it
was not running with FFC and cursor warp both off). Context switches
are not per-record wake counts. The separate location thread still
receives cursor callbacks; these owner-wait measurements do not establish
process-wide idle, physical 1,000 Hz, or full G3 gaming sign-off.

### Windows P0 fixture recheck (2026-12-16)

Native Windows 11, trace build from `8e0d8223`, fixture-only management. The
motion and focus runs used stock 8 px logical gaps, focus-follows-cursor on,
and cursor warp off. The restart run used the normal pager with auto-hide off.

| Check | Observed result | Limit |
| --- | --- | --- |
| Background CLI focus-right | Production directional dispatch (`edge: cli`) reached the right-hand fixture in the native foreground readback within 153 ms. Start was not foreground at readback; the driver sent no input and the production focus path has no input prime or retry. | No physical chord or OS-wide API audit. |
| Guarded synthetic pointer motion | Eight in-window moves, then one absolute move to the other fixture, with exact native cursor readbacks. Foreground followed the crossing and the Raw Input witness advanced. The crossing interval recorded 10 owner waits in 4.017 s (2.49/s). | An endpoint jump does not test motion through the gap, rapid successive crossings, or border jitter. The in-window moves did not get a separate wait-rate sample. |
| Borderless fullscreen | The unscoped fixture triggered limited suspension; both 16-move batches were accepted with exact end-position readback. The same owner resumed on return to windowed mode and focus followed another guarded crossing; the witness advanced again. The enclosing resume/crossing interval was 11 owner waits in 2.047 s (5.37/s). | This interval includes foreground and fixture boundary work, not a 1,000 Hz sweep. No separate suspended burst wait-rate sample was available. |
| Idle and CPU | The motion run recorded 7 waits in 6.014 s (1.16/s) before motion and 1 wait in 2.008 s (0.50/s) at final idle. Owner process CPU deltas at the sample boundaries were 15 ms idle, 31 ms crossing and 78 ms resume/crossing; the suspended burst registered no CPU-time increment. | Owner waits are not process wakes and a zero CPU delta is resolution-limited. The thread counter query returned no usable sample; these short trace runs do not establish the 2.0/s process steady gate or the CPU gate. |
| Explorer restart | Exact Explorer termination did not auto-relaunch the shell within 30 s. On a fresh leg, one ordinary same-session relaunch restored the shell while the same owner and fixture stayed live. The trace showed taskbar disappearance, rediscovery and hook reinstall. A new visible primary pager was 2 physical px left of the independently read tray edge before and after restart; the edge itself did not move. | Native restart and primary freshness proven; not a repeat of secondary-display or changing-edge acceptance. |

Graceful stop and independent restore left no owned processes, ledger or
pending control files. Settings bytes, Mouse Snap and taskbar state matched
their preimages. The elevated G1-B audit was not run: the audit shell requires
elevation while the tiler remains at medium integrity. Source inspection
distinguished an uncached open denial (retried on later observation) from a
readable elevated process (query handle cached, window rejected by the integrity
gate). The runtime cases and counts still need the
[G1-B audit](../../docs/changes/gaming-verification-protocol.md#22-part-g1-b-dynamic-runtime-anti-cheat-verification-30-s-game--1000-hz-sweep).

### macOS bundle launch and scope

Standalone Cargo/direct-executable launch works, but has no LaunchServices
bundle identity and cannot match a bundle-scoped tiler run. For scoped tests,
build the development-only, regular-policy fixture bundle instead:

```sh
mise exec -- just fixture-app 'OmniTiler Mac Dev'
mise exec -- just fixture-verify
```

Use the existing persistent development signing identity (replace the example
name if needed); the builder refuses ad-hoc fallback, builds locked/offline,
honors `CARGO_TARGET_DIR` for the source binary, and assembles the fixed output
`target/macos/OmniTilerLiveFixture.app`. It targets macOS 15 on Apple Silicon.
No permission grants or settings changes are performed.

Launch a fresh instance through LaunchServices, not its inner executable.
The following is a template: replace each `/ABSOLUTE/PRIVATE/RUN` with the
same newly created, owned `0700` directory and `/ABSOLUTE/REPO` with the repo
root. The socket path must fit the platform's Unix-socket path limit.

```sh
open -n --stdout /ABSOLUTE/PRIVATE/RUN/announcement.json --stderr /ABSOLUTE/PRIVATE/RUN/stderr.log /ABSOLUTE/REPO/target/macos/OmniTilerLiveFixture.app --args serve --dir /ABSOLUTE/PRIVATE/RUN
```

Read the single announcement JSON line for `socket`, `pid` and `nonce`, then
use the same `send` protocol above (prefix Cargo with `mise exec --` and add
`--offline`). Bind ownership to that announcement, native executable and
launch lifetime, and a fresh CG/AX window join before effects. After
`shutdown`, verify process/window/socket absence; remove only the owned log
files and now-empty private directory. `open` does not report the fixture's
exit status: verify teardown rather than treating its success as server success.

The bundle ID is **`io.github.omnitiler.live-fixture`**. Keep regular activation
policy: `LSUIElement=true` makes the current classifier exclude fixture windows
as `AccessoryPolicy`. Read-only `scope-inspect --scope
io.github.omnitiler.live-fixture` verified a real bundle/launch date and
`AXWindow`/`AXStandardWindow` windows classified `Tile`, including a
borderless/non-resizable window. Future integrated tests must explicitly
scope this bundle and follow the [macOS live guide](../../docs/live-macos-testing.md#fixture-first-live-tests).
Integrated coverage is listed below.

For rapid workspace selections, use the guarded
[`fixture-leg` rapid workspace procedure](../../docs/live-macos-testing.md#rapid-workspace-selection).
It starts the signed fixture with the macOS-only `serve --all-desktops`
option. This opt-in limits the server to one window at a time, refuses
fullscreen requests, and uses AppKit's `CanJoinAllSpaces` on that window.
Normal fixture launches are unchanged. The rapid controller posts bounded
chords only on its owned Desktops after exact foreground and window proof,
then checks the native current Desktop independently of the product trace.
The mode grants no input authority and needs no setting or Space-assignment
change.

For the detached fullscreen regression, use the guarded
[`fixture-leg --chord detached-fullscreen` procedure](../../docs/live-macos-testing.md#detached-fullscreen-regression).
It launches its own signed fixture and product for each case; do not start a
standalone fixture for it. The arm exercises both display roles and trailing
Desktop reuse once per output. The main case is accepted; the non-main case
and trailing reuse are still pending native acceptance.

### macOS standalone evidence (2026-10-20)

Native desktop checks used CG owner-PID/window joins, fixture-only AX window
IDs/roles/frames and LaunchServices identity, not socket replies alone.

| Operation / field | Observed result |
| --- | --- |
| `spawn`, `get`, `list`, ordered `batch` | Passed; multiple native windows and independent AX/CG joins |
| `set` geometry, min/max, title/description | Accepted; resize wait matched, native frames corroborated geometry; min/max enforcement and rendered text not independently proved |
| `subscribe`, `unsubscribe` | Same connection received exactly one created and one closed event; final list reply completed |
| Decorations, non-resizable windows | Creation and runtime decoration toggles plus subsequent socket dispatch passed after the readback fix below |
| Focus | `focus:true` accepted, fixture focused readback true and native application active; physical focus/shortcut behavior not tested |
| Hide/show, minimize/restore, maximize/windowed | Passed; native visibility/minimized/frame changes observed |
| Level, cursor, buttons, increments, theme, transparency, blur | Accepted hints; no visual, input-passthrough or enforcement claim (CG topmost layer observed) |
| X11-only type/override-redirect | Unsupported on macOS, without fake native effects |
| `close` | Removed owned windows without exiting server; empty list then respawn worked |
| `shutdown` | Direct child exited 0; bundled process exited; owned windows/socket cleaned |
| Compact output / observation deadlines | Resize matched; deliberate mismatch timed out with nonzero exit |

Fixture sizes/positions are physical pixels; CG/AX frames are logical points
and include outer chrome. Convert by `scale_factor`, distinguish inner size
from outer bounds, and allow for native decoration/transition differences.

macOS winit 0.30.13's `is_maximized()` temporarily changes style masks on
borderless or non-resizable windows. Calling it from geometry feedback caused
an event storm and socket starvation. The fixture now skips that getter for
those windows: `observed.mode` is unknown (`null`) unless minimized, never a
cached request presented as windowed/maximized. Normal decorated/resizable
windows retain zoom readback. Fullscreen modes were not exercised: native
fullscreen can create a Space and exclusive mode can change the display mode.

Offline crate gates passed: 121 tests, strict all-target clippy and fmt.
The two formerly failing oversized-frame tests now keep their writer alive
until the reader finishes; macOS timeout changes after peer closure returned
`EINVAL` and masked `TooLong`. The reader's size-cap assertions are unchanged.
Protected-window geometry stayed unchanged and owned live resources were
cleaned. Minimum-OS runtime coverage remains a separate check.

### macOS with OmniTiler active (2026-10-20)

After the live guide's preflight and ownership gates, launch the signed fixture
bundle above, then use the bounded, exact-scope tiler route:

```sh
mise exec -- just tile --user-start --scope io.github.omnitiler.live-fixture --seconds 90 --input tap
```

Native desktop integration passed with the tap running. Source revision,
artifact hashes/signatures, process lifetimes and scoped raw readbacks were
retained outside the repository. Fixture caller IDs were joined through their
native sentinel titles to CG/AX window IDs before comparing geometry.

| Check | Observed result |
| --- | --- |
| Admission and layout | One full tile, two side-by-side tiles, then three tiles (one full-height plus two stacked); all standard windows classified `Tile` |
| Socket versus native geometry | Physical outer position divided by scale matched CG/AX position; content width matched outer width, and the measured content-to-outer height difference was 32 logical points for these decorated windows, not a universal constant |
| Socket focus on two windows | `observed.focused:true`, exact native `AXFocusedWindow` ID and active fixture PID agreed |
| Socket resize while tiled | Readbacks reconverged to the prior tiled layout; the transient client size was not captured, so no claim about its visible duration |
| Close/reflow | Three to two to one windows re-tiled; full socket, AX and CG readbacks agreed after each close |
| Tap and shutdown | Completed with `shutdown_clean:true`, clean joins and no retained workers, input refusals or disable events; zero chord deliveries, so lifecycle only, not hotkey-effect proof |
| Teardown | Owned fixture/tiler processes, windows, sockets and awake helpers removed; protected-window records, display topology and native Space row/current matched their preimages |

One transient backend observation failed, then a later snapshot published
successfully; no topology failure or shutdown shortfall was reported.

AppKit can retain auxiliary offscreen CG entries that are not caller windows.
Count and compare the fixture's joined AX windows, not every process-owned CG
entry. Tiler stop leaves fixture geometry in place; shut down owned fixture
windows afterwards rather than assuming stop restores them.

Remaining input/workspace gap: `owned-post`/`owned-focus` authenticate legacy
probe/helper spawn records, not fixture socket announcements or this bundle.
The stay/trailing diagnostic injections accept only a TextEdit scope. No such
guard was bypassed and no native Space/settings mutation was exercised here.
Product focus/move chords and managed select/send/trailing therefore remain
unverified with this fixture; use physical keys on identified fixture windows,
or port the guarded diagnostic harness with an explicit fixture ownership
contract before automating them. Socket focus/resize is not evidence for those
product actions. See the [integration record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/macos-fixture-tiler-integration.md).

Expected backend differences (not failures):

- On X11, `"x11_window_type":"dialog"` creates a dialog-typed window
  (useful for tiler float/classification checks). On Wayland the same spawn
  reports `"x11_window_type"` unsupported and creates a normal window.
- `"x11_window_type":"splash"` uses the same creation-only X11 hint
  (`_NET_WM_WINDOW_TYPE_SPLASH`). On KDE Wayland use the forced X11/XWayland
  launch below: native Wayland cannot express this type through winit and
  reports it unsupported. Class and sentinel identity stay unchanged.
- `mode:borderless_fullscreen` is the portable fullscreen smoke (works on
  both backends where the compositor honors it). `mode:exclusive_fullscreen`
  additionally needs a real display video mode and is reported `unsupported`
  on Wayland and headless runs instead of faked.
- Wayland reports `position_outer_px`, restore-from-minimize, and `visible`
  as `unsupported`, and sizes are negotiated with the compositor (observed
  may differ from requested; compare both fields, do not assume equality).
  A set X11 fullscreen stays null in `observed` (setter cache, not a
  readback) while `configured` keeps the sent value.
- Backend selection is the standard winit rule, not an env override:
  Wayland wins when `WAYLAND_DISPLAY`/`WAYLAND_SOCKET` is set, otherwise
  X11 when `DISPLAY` is set. For the X11 run on a KDE session that also
  exports Wayland variables: `env -u WAYLAND_DISPLAY -u WAYLAND_SOCKET
  cargo run --locked -p tiler-live-fixture -- serve --dir "$RUN_DIR"`.
- Host chrome only: normal decorations, title and borders. No custom hooks.

`send` also reads JSON lines from stdin when no payload arguments are given,
and injects the announced nonce into requests that omit it.

Client waiting rules (`send --events N`, `send --follow`):

- Replies are matched by `request_id`; events interleave freely, so a
  single connection can subscribe and then mutate (as the smoke does).
- `--events N` counts real events only, never the `subscribed` handshake,
  even when they arrive before all replies. `--events 0` returns as soon
  as the replies are in and never hangs.
- Without `--follow`, reads have a 30 s request/response deadline so a
  wedged server cannot hang scripts forever. `--follow` is the deliberate
  indefinite subscription: no deadline, ends with Ctrl-C or server EOF.

### Compact output and observation waits

`send --compact` omits null-valued optional snapshot fields in printed JSON
only. Missing fields in this view mean unknown/unset, not false. Errors,
per-field outcomes, `unsupported`, `settled`, and the requested/configured/
observed distinction remain. Wire snapshots and in-window text stay full.

```sh
run --compact '{"v":1,"request_id":"brief","op":"get","ids":["a"]}'
run --compact --wait-ms 3000 --expect '{"a":{"size_px":[800,600]}}' \
  '{"v":1,"request_id":"resize-wait","op":"set","ids":["a"],"patch":{"size_px":[800,600]}}'
```

- `--expect` maps caller IDs to nonempty **observed** field subsets:
  `size_px`, `position_outer_px`, `mode`, `visible`, `focused`,
  `scale_factor`, `logical_size_px`. Unknown/null never matches. Unsupported
  readbacks can therefore reach the deadline even after an accepted setter.
- On Wayland, fullscreen and maximized come from compositor configures.
  With neither state set, `observed.mode` is `windowed` only while the window
  has keyboard focus. Without focus it is `null`: Wayland cannot tell the
  fixture whether the window is in the background or minimized. In that
  case `--expect '{"a":{"mode":"windowed"}}'` waits for a matching observation
  or times out; an accepted setter is not a match.
- `--wait-ms` and `--expect` are required together. A positive caller-chosen
  deadline bounds the whole socket exchange: hosts can clamp/ignore requests
  or withhold state, so scripts must not hang. No fixed sleep or read polling:
  the client subscribes before mutations, gets one baseline afterward, then
  waits for state events using the remaining absolute deadline.
- Completion requires all request replies and the latest observations to
  match. This is a point-in-time observation, not a promise of future stability.
  Final JSON reports `wait:matched`, `wait:timeout` or `wait:failed`, elapsed
  time and latest snapshots. Timeout/failure exits nonzero. Closed/missing
  windows, failed replies, errors and premature EOF fail promptly.
- Payload request IDs must be unique and explicit. Internal subscription/get
  replies are hidden. Waiting cannot combine with `--events`, `--follow`,
  or payload `subscribe`/`unsubscribe`/`shutdown` (the waiter owns its connection's
  subscription). Ordered non-atomic window batches remain available.

If `serve` is killed with a signal instead of `shutdown`, only remove the
exact owned resources (never a broad directory remove):

```sh
rm -f "$RUN_DIR/fixture.sock"
rmdir "$RUN_DIR"  # only when you created this run dir; never touch preexisting dirs
```

## Command reference

### `serve [--dir PATH] [--socket-name NAME]`

Starts the fixture server on the calling thread's winit event loop and
prints exactly one stdout line: `{"socket":...,"nonce":...,"pid":...}`.
All other output goes to stderr and never carries the nonce.

| Flag | Type | Default | Notes |
| --- | --- | --- | --- |
| `--dir` | path | `$XDG_RUNTIME_DIR/tiler-live-fixture-<pid>-<rand>`, else `$TMP/tiler-live-fixture-<pid>-<rand>` | Created non-recursively (parents must exist). On Unix must be an owned private real dir (mode `0700`, symlinks refused, never chmodded); on Windows lifecycle/naming only. |
| `--socket-name` | plain file name | `fixture.sock` | No separators or NUL. On Windows becomes the trailing component of the pipe name. |

Exit status is `2` on CLI misuse, `1` on bind/entropy/event-loop failure,
`0` after a clean `shutdown`.

### `send --socket PATH [mode flags] [JSON...]`

One client connection: forwards JSON lines from arguments (or stdin when no
arguments are given) and prints reply/event lines.
Set `TILER_LIVE_FIXTURE_NONCE` in the client's environment to the 64-hex-digit
per-run secret from the announcement. Do not include the secret in JSON
passed as an argument. The client injects it into payloads that omit `nonce`;
explicit nonce fields are kept. Non-Windows legacy scripts may still pass
`--nonce`; Windows does not accept that flag.

| Flag | Type | Default | Notes |
| --- | --- | --- | --- |
| `--socket` | path (required) | - | Unix socket path, or verbatim Windows pipe name from the announcement. |
| `--events N` | u64 | off | Complete after all replies plus N real events. `0` returns with the replies. |
| `--follow` | switch | off | Indefinite subscription, no read deadline. Ends on Ctrl-C or server EOF. |
| `--compact` | switch | off | Strip null-valued optional snapshot fields from printed JSON only. |
| `--wait-ms N` | u64, positive | off | Absolute-deadline observation wait; requires `--expect`, forbids `--events`/`--follow` and lifecycle payloads. |
| `--expect JSON` | object | off | `{id: {observed-field: value, ...}}`; every id needs a nonempty subset of the observed fields listed above. |

Exit status is `2` on CLI misuse, `1` on transport/wait failure (`wait:timeout`
and `wait:failed` both exit nonzero), `0` when the completion rule is met.

## Protocol

- One JSON object per line, max 1 MiB per frame (oversize frames close the
  connection). Every request carries `v: 1`, `request_id`, `nonce`, `op`.
- Caller ids match `[A-Za-z0-9_.-]+`, 1..=64 bytes. `request_id` is 1..=128
  bytes. Unknown op/field names are rejected, including inside `batch` items.
- Replies echo `request_id` (`ok` plus `result`, or `ok:false` plus `error`).
  ID-list ops return per-window entries with `ok`, `error`, `snapshot` and
  per-field `fields` outcomes (`accepted` or `unsupported`, optional `detail`).
- Snapshots carry `requested` (caller intent, may hold unsupported values)
  beside `observed` (unknown is null, never a request echo), `configured`
  (only values the host actually took where no trustworthy readback exists:
  explicitly a cache, never refused values), `unsupported`, and `settled`.
- `settled` is geometry feedback only: accepted size/position changes make it
  false; move/resize/scale feedback, or a fresh matching geometry `get`, makes
  it true. Mode/hint-only changes do not make it pending. A settled window
  can still differ from requested geometry; prefer observed predicates.
- Accepted means the host took the request, never that it settled on the
  value. Unsupported actions are reported per field, never faked.
- Subscriptions are connection-scoped: a repeat `subscribe` from the same
  connection replaces the filter (never duplicates events), `unsubscribe`
  removes that connection's entry, and a disconnect forgets it (plus lazy
  cleanup when a broadcast fails). Filter names are `created`, `state`,
  `closed`, `error`, `all`. An empty `events` filter is rejected;
  omit `events` for `["all"]`. The `subscribed` handshake marker is not an event.
- Event envelopes are `{"event":"created"|"state","id":...,"snapshot":...}`,
  `{"event":"closed","id":...}` or
  `{"event":"error","id":null|"id","message":...}`. State events may repeat
  unchanged observations and carry no exclusive request-causality claim.
- Closing windows never exits the server, even when none remain. Only
  `shutdown` (or killing the process) ends the run.

### Ops and required fields

| Op | Required fields | Notes |
| --- | --- | --- |
| `spawn` | `windows`: nonempty list of `{id, ...fields}` | Many windows in one request, in list order. Use `parent` and `modal` for an owned dialog. Defaults fill `mode:windowed`, `visible:true`, `x11_window_type:normal`. |
| `set` | `ids`: nonempty id list; `patch`: field subset | `ids` may name unknown windows; those entries fail per-window. A merged min/max contradiction is rejected before reaching the host. |
| `set_modal` | `ids`: nonempty id list; `modal`: boolean | Changes the modal hint on existing Wayland toplevels without recreating them. Unknown ids fail per-window. |
| `get` | `ids`: nonempty id list | Returns snapshots. Unknown ids fail per-window. |
| `close` | `ids`: nonempty id list | Unknown ids fail per-window. |
| `list` | - | Returns caller ids only; use `get` for snapshots. |
| `batch` | `items`: nonempty list | Ordered, non-atomic. Items accept only `spawn`/`set`/`set_modal`/`get`/`close`/`list` with the same per-item required fields; `subscribe`/`unsubscribe`/`shutdown`/nested `batch` are rejected per item. |
| `subscribe` | `events`: optional filter list | See filter names above. |
| `unsubscribe` | - | Removes this connection's subscription. |
| `pause_ui` | `duration_ms`: integer in the short band 200..=500 or the long band 3000..=10000 | Windows only. Queues the ack to its IO thread, then the UI thread blocks; fixture-side start/end evidence is stamped around the sleep. Rejected inside `batch`. See below. |
| `shutdown` | - | Closes windows, removes the owned socket, exits 0. |

### Opening and closing owned dialogs

Use `spawn` with the caller ID of an open fixture window as `parent`.
An earlier item in the same `spawn` request or `batch` counts. A dialog
can itself own a dialog. `modal` defaults to `false` for a dialog, and
cannot be supplied without `parent`. Both fields are creation-only;
a refused dialog spawn does not open an ordinary window.

```sh
run '{"v":1,"request_id":"owner","op":"spawn","windows":[{"id":"owner"}]}'
run '{"v":1,"request_id":"nonmodal","op":"spawn","windows":[{"id":"palette","parent":"owner"}]}'
run '{"v":1,"request_id":"modal","op":"spawn","windows":[{"id":"dialog","parent":"owner","modal":true}]}'
run '{"v":1,"request_id":"nested","op":"spawn","windows":[{"id":"nested","parent":"dialog","modal":true}]}'
run '{"v":1,"request_id":"dialog-state","op":"get","ids":["owner","dialog","nested"]}'
run '{"v":1,"request_id":"close-dialog","op":"close","ids":["dialog"]}'
run '{"v":1,"request_id":"close-owner","op":"close","ids":["owner"]}'
```

Dialogs keep the normal fixture sentinel identity. `requested` records the
supplied fields, while `configured.parent` and `configured.modal` describe
the relationship the fixture configured, not native readback. On surviving
dialogs, closing the parent removes `configured.parent` without rewriting
`requested.parent`. A surviving dialog remains open even if the native
window manager changes its dialog classification or focus. To close a Linux
family explicitly, list its members deepest first in `close.ids`.

| Backend | Non-modal | Modal | What happens when the parent closes |
| --- | --- | --- | --- |
| Wayland | `xdg_toplevel.set_parent`; requires a mapped parent | Same, plus `xdg_wm_dialog_v1`; refused without that global | The fixture destroys only the parent. xdg-shell specifies clearing the link or reparenting to a grandparent on unmap; Mutter may still report the old parent. |
| X11 / XWayland | `WM_TRANSIENT_FOR` and `_NET_WM_WINDOW_TYPE_DIALOG` | Same, plus `_NET_WM_STATE_MODAL`, set before mapping | The fixture destroys only the parent and leaves the child open with `WM_TRANSIENT_FOR` still naming the destroyed XID. The WM decides how to treat it. |
| Windows | Owned top-level HWND (`GW_OWNER`) | Same, with owner input disabled until the last modal child closes | Win32 destroys owned windows with their owner. The fixture closes descendants first, restoring each owner before destroying its last modal child so activation can return. |
| macOS | Unsupported: winit cannot create an `NSPanel` | AppKit `beginSheet`; sheets must start visible and windowed. A second sheet on the same parent is refused. Nesting attaches a sheet to a sheet, not a floating panel. | The fixture ends attached sheets before their parent closes. |

Closing only a dialog leaves its owner open. If the dialog itself owns a
nested dialog, apply the parent-close rule above to that nested dialog.
Modal owners may refuse a desktop close gesture; the fixture `close` command
still works. `shutdown` closes all windows, descendants first.

On private headless Mutter 51.1, non-modal dialogs had the requested native
parent and were classified `NORMAL` on Wayland and `DIALOG` on XWayland.
Modal dialogs (including nested ones) were `MODAL_DIALOG` on both.
After closing the root or the middle dialog, surviving children still
reported the closed window as their transient parent in Mutter, even
though the fixture dropped that ID from `configured.parent`. An X11 hidden
owner also illustrates the readback distinction: the fixture wrote a
transient hint, but Mutter did not report a parent for that dialog.

### Toggling a Wayland modal dialog (`set_modal`)

Use the id of an already open fixture window. The same toplevel stays open
through both transitions:

```sh
run '{"v":1,"request_id":"modal-on","op":"set_modal","ids":["a"],"modal":true}'
run '{"v":1,"request_id":"modal-off","op":"set_modal","ids":["a"],"modal":false}'
```

Requires Wayland and the compositor's `xdg_wm_dialog_v1` global. X11,
Windows, macOS and Wayland compositors without the global return a
per-window `ok:false` with `modal` marked `unsupported` in `fields`.
Repeating the current state succeeds without reissuing the hint. The
operation doesn't set a parent or create a non-modal dialog. A successful
reply is not compositor readback.

On Mutter 51.2, setting the hint changes the window type to `MODAL_DIALOG`;
unsetting restores `NORMAL` ([`meta-wayland-xdg-dialog.c:69-108`](https://gitlab.gnome.org/GNOME/mutter/-/blob/51.2/src/wayland/meta-wayland-xdg-dialog.c#L69-108)).
The fixture uses the public dialog protocol on winit's own connection,
through the Linux-only `dialog_wayland.rs` boundary.

### Pausing the Windows UI thread (`pause_ui`)

Windows only, for timing daemon control against a known unresponsive
window. Build ahead and drive the pause from the resolved prebuilt
binary, never `cargo run`, so no build happens inside the timed window:

```powershell
# Before starting the server (repo root):
mise exec -- cargo build --locked -p tiler-live-fixture
$meta = mise exec -- cargo metadata --offline --format-version 1 | ConvertFrom-Json
$fixtureExe = Join-Path $meta.target_directory 'debug\tiler-live-fixture.exe'
# Terminal 1, from the same prebuilt binary:
& $fixtureExe serve
```

The single UI (main) thread that owns every window in the fixture
process queues the acknowledgement to its IO thread, then blocks for
`duration_ms`: window messages go unpumped while the transport threads
stay alive, keep accepting requests and queue them for the resumed UI
thread, which answers them in order. No window is created, destroyed or
moved, and fixture replies before and after the pause are unaffected. A
missing or out-of-range `duration_ms` is rejected without pausing, and
non-Windows backends reply `ok:false` without pausing.

Two duration bands are accepted. The short band `200..=500` ms is the
original overlap probe and is unchanged. The long band `3000..=10000` ms
is hard-capped at 10000 ms: it forces a 2 s hide timeout with margin for
both a graceful stop and a hard-kill adoption inside the same pause.
Durations in the gap (`501..=2999`, `10001+`) are rejected without
pausing, so no unplanned middle duration can land.

#### Actual start/end evidence (never the ack)

Queueing the acknowledgement is not client receipt: the IO thread writes
it afterwards, possibly after the sleep has already started, so ack
receipt is never treated as the pause start. The fixture stamps the
actual sleep itself and emits exactly one structured stderr row per
accepted pause - there is no pause subscription event:

`tiler-live-fixture: pause_ui {"requested_ms":N,"started_unix_ms":N|null,"ended_unix_ms":N|null,"slept_ms":N}`

`started_unix_ms` is taken just before the sleep and `ended_unix_ms`
just after waking, as integer Unix epoch milliseconds when the system
clock is readable (`null` when it is not - unknown UTC never looks like
a fabricated zero). `slept_ms` is the monotonic (`Instant`) elapsed
span, valid even when UTC is unknown. Stdout stays announcement-only
for scripts that parse the startup announcement line; evidence never
goes there.

The provable unpumped interval is `[started_unix_ms, ended_unix_ms]` from
the stderr row when both are non-null (fall back to `slept_ms` plus
the client-side interval below when UTC is unknown) - that, not any
client-side `tAck` arithmetic alone, is what a timed leg claims. For
scripts that cannot read stderr, the conservative client-side interval
still works as before:
record `t0` immediately before sending the pause request and `tAck` when
the acknowledgement is received; the sleep starts after queueing, at or
after `t0`, so the interval `[tAck, t0 + duration_ms]` is provable when
nonempty. Prefer the evidence record whenever it is available:

```powershell
# Terminal 2, announcement pasted as in the smoke section:
$prior = $env:TILER_LIVE_FIXTURE_NONCE
$env:TILER_LIVE_FIXTURE_NONCE = $ann.nonce
try {
    & $fixtureExe send --socket $ann.socket '{"v":1,"request_id":"alive-before","op":"get","ids":["a"]}'
    $t0 = [DateTimeOffset]::UtcNow
    & $fixtureExe send --socket $ann.socket '{"v":1,"request_id":"pause1","op":"pause_ui","duration_ms":300}'
    $tAck = [DateTimeOffset]::UtcNow
    # Fallback provable interval: [$tAck, $t0.AddMilliseconds(300)], if nonempty.
    # Preferred: the [started_unix_ms, ended_unix_ms] evidence on stderr.
    <daemon control command>
    & $fixtureExe send --socket $ann.socket '{"v":1,"request_id":"alive-after","op":"get","ids":["a"]}'
} finally { $env:TILER_LIVE_FIXTURE_NONCE = $prior }
```

For a 2 s hide-timeout leg use the long band, e.g. `"duration_ms":10000`:
the unpumped interval then covers the timeout plus a graceful-stop and
hard-kill adoption attempt. A query attempted *during* the pause still
cannot be witnessed by the counters below (the UI thread is asleep and
the subclass proc cannot run; a timed-out cross-thread send is withdrawn
before dispatch): only the evidence interval proves that overlap. Any
post-resume adoption retry does dispatch and is counted normally.

#### `WM_GETMINMAXINFO` receipt witness (Windows)

Each fixture window is subclassed just after creation with a per-HWND
witness that counts every `WM_GETMINMAXINFO` delivery to that exact
HWND from install onward (creation plumbing before install is not
counted). Windows itself sends this message to a window for its own
resize/maximize handling, so `total` alone proves nothing about who
asked. The delivery arrives through a subclass proc that reads
`InSendMessageEx` before chaining, and counters are exposed in
snapshots as `observed.getminmaxinfo` (`null` off-Windows or when
installation failed or the witness was lost - never faked zeroes; a
non-null value is itself the install witness, there is no separate
flag):

| Field | Meaning |
| --- | --- |
| `total` | Every delivery to this HWND since install. |
| `external_send` | Cross-thread candidates: deliveries whose report carries the `ISMEX_SEND` bit (mixed/nested flags included) - the only shape a foreign query such as the daemon's bounded `SendMessageTimeoutW` hint query can take. The witness never reclassifies beyond that bit; false positives are resolved by the controls below. |
| `last_external_send_mono_ms` | `GetTickCount64` receipt tick (ms since boot) of the most recent candidate, stamped at outer receive before chaining; `0` = none yet. One value, no ring. Compare only against other `GetTickCount64` evidence on the same boot (for example the daemon's own tick-stamped exit bracket); wall-clock fields from other clocks do not bracket it. |
| `last_external_style` | Live `GWL_STYLE` of that same candidate, read before chaining. Meaningful only when `external_send` is nonzero. A caption-bearing style rules out borderless fullscreen at receipt; it does not date the send. |

Scope: deliveries to this fixture's own HWNDs only. The witness never
claims a sender thread or process id - `InSendMessageEx` exposes no such
identity - so attributing a count to OmniTiler requires controls, never
the counter alone. The criterion for the fullscreen/hints leg is "no
OmniTiler query while fullscreen", not "Windows never uses this
message": system self-deliveries keep counting in `total` even in
fullscreen, and that is expected. A single `last_external_send_mono_ms`
brackets one candidate against independent monotonic evidence (for
example an exit that must precede it); multiple candidates in the exit
bracket overwrite the tick and stay inconclusive - do not widen the
fixture API to resolve them.

Readout protocol for a fullscreen/hints leg (borderless fullscreen is
already a supported spawn/set mode):

1. Quiet owner-off control: with the daemon stopped, spawn the window
   (windowed, then borderless fullscreen), settle, and snapshot
   `getminmaxinfo` twice around a quiet interval. Record the baseline
   `total` growth from system/winit plumbing alone. Any `external_send`
   growth here means the candidate bucket has false positives on this
   setup: the leg's threshold is that baseline, never zero by assumption.
2. Positive control: with the daemon running against the windowed
   fixture, trigger its hint query path and confirm `external_send`
   increments from the baseline snapshot. If it does not, the leg is
   inconclusive - do not claim either direction from this witness.
3. Fullscreen leg: enter borderless fullscreen, snapshot, exercise the
   daemon, snapshot again. Claim "no query while fullscreen" only when
   `external_send` is unchanged across the leg; any delta beyond the
   quiet baseline is ambiguous - investigate (other-thread senders
   exist) rather than attributing it to the daemon. `total` may still
   grow from system plumbing; that alone refutes nothing. When exactly
   one new candidate appears, compare `last_external_send_mono_ms`
   against the independently bracketed exit. If both share a clock
   tick, a caption-bearing `last_external_style` proves the delivery
   itself landed outside borderless fullscreen.
4. Paused-hint leg: a hint query attempted during `pause_ui` cannot be
   counted (see above); `pause_ui` evidence is the only progress API
   for the paused interval - use its `[started_unix_ms, ended_unix_ms]`
   for the overlap claim, and expect any post-resume adoption retry to
   increment `external_send` normally. There is no supportable "query
   received while paused" witness without a bigger fixture API than
   read-only receive diagnostics; do not widen one for this leg.

## Settable fields, types, defaults and backend limits

Every field below works with `spawn`/`set` unless marked creation-only.
These are requests/hints, not proof of compositor effects. Values without
trustworthy readback live in `configured`, never in `observed`. `focus` and
`attention` are one-shot actions: reported per field, never persisted in
`requested`/`configured`, never replayed by unrelated sets. A `set` patch
touches only the fields it names: omitting a field leaves the stored value
unchanged (merging overlays `Some` fields only; unrelated sets never replay
one-shot actions). JSON `null` also means unset/no change, not reset: min/max
constraints cannot be cleared through this protocol. Refused persistent
intent stays in `requested`; its `unsupported` tag survives unrelated changes
until that field is accepted again.

Spawn-request defaults are injected into `requested` for three fields only:
`mode:windowed`, `visible:true`, `x11_window_type:normal`. Every other unset
field stays absent in `requested`, and creation applies only the fields that
are present on top of winit `WindowAttributes::default()` (`resizable:true`,
`decorations:true`, `visible:true`, `window_level:Normal`,
`enabled_buttons:all`, `transparent:false`, `blur:false`, no size/min/max/
position/increments/theme). The "Unset" column gives `requested` then
effective creation behavior.

| Field | Wire type / bounds | Unset: requested -> effective |
| --- | --- | --- |
| `size_px` | `[u32,u32]`, each 1..=u32::MAX | absent -> no `with_inner_size`; winit `inner_size:None` takes the backend default size. (The 640x480 fallback exists only in the `FakeHost` test double.) Observed reports the real size. Wayland negotiates; X11 enforces min/max on programmatic resize. |
| `min_size_px` / `max_size_px` | `[u32,u32]`, each 1..=u32::MAX; merged min<=max per axis enforced, including merged with stored values on `set` | absent -> no constraints. X11 enforces; Wayland accepts out-of-hint requests, so hints are not a portable clamp. |
| `resizable` | bool | absent -> winit default `true`. Governs user resizing, not every programmatic change. |
| `decorations` | bool | absent -> winit default `true`. Runtime-toggleable where supported; no cross-backend readback (cache only). |
| `mode` | `windowed` (requested default) / `maximized` / `minimized` / `borderless_fullscreen` / `exclusive_fullscreen` | Default creates windowed; `minimized` requests minimize immediately after creation. `maximized` sets the maximized attr; borderless sets borderless fullscreen; exclusive takes the first enumerated video mode or reports `unsupported`. Wayland: no restore-from-minimize; exclusive unsupported. X11: set fullscreen stays null in `observed` (setter cache), `configured` keeps the sent value. Exclusive can change the display mode; not exercised in desktop-preserving checks. |
| `position_outer_px` | `[i32,i32]`, any 32-bit signed pair | absent -> backend places the window. Wayland unsupported; X11 readback can differ by a decoration offset. |
| `visible` | bool (requested default `true`) | `true` applies `with_visible(true)` where supported; Wayland reports `show`/`hide` unsupported. Spawn `visible:false` creates hidden where supported. |
| `description` | string, max 65536 bytes | absent -> none. Local-only: stays in `requested`, never `configured`; rendered wrapped in-window. |
| `title` | string suffix, no `\n`/`\r`; length bounded by the 1 MiB frame | absent or empty -> no suffix. Appended to the server-controlled `sentinel/id/run-tag` prefix. No Linux title readback; `snapshot.title` is constructed, not observed. |
| `x11_window_type` | `normal` (requested default) / `dialog` / `utility` / `splash`, creation-only | X11 creation attr; Wayland accepts `normal` as a no-op and reports other values unsupported. Runtime changes report unsupported, never recreate. Windows/macOS likewise report non-normal types unsupported. |
| `parent` | caller ID of an open fixture window, creation-only | Absent -> ordinary window; present -> owned dialog. See backend table above. |
| `modal` | bool, creation-only with `parent` | Absent -> non-modal with a parent; otherwise no dialog hint. `set_modal` is a separate Wayland-only action. |
| `override_redirect` | bool, creation-only | absent -> winit default `false` (managed window). `true` off X11 reports unsupported; runtime changes never recreate. |
| `window_level` | `always_on_top` / `normal` / `always_on_bottom` | absent -> winit default `Normal`. X11/Windows/macOS hint; Wayland non-normal unsupported, normal accepted as default no-op. |
| `focus` | bool, one-shot, never stored | absent -> no request. `false` does nothing; `true` requests raise/focus where supported. Wayland `focus_window` is a winit no-op, so true reports unsupported; use real `observed.focused`. |
| `attention` | `informational` / `critical` / `clear`, one-shot, never stored | absent -> no request. X11 urgency collapses severity; clear clears the WM_HINTS urgency bit but KWin keeps `_NET_WM_STATE_DEMANDS_ATTENTION` on an inactive window until it is activated (accepted is not proof of withdrawal); Wayland needs activation protocol/context and cannot clear; macOS clear is a winit no-op. |
| `cursor_visible` | bool | absent -> winit default cursor (visible). No readback; no capture, grab or global pointer move. |
| `cursor_hittest` | bool; `false` makes content input-passthrough | absent -> default hit-testing. Safe winit result reported per field; host refusal is unsupported. |
| `enabled_buttons` | array of `close` / `minimize` / `maximize`; empty disables all | absent -> winit `WindowButtons::all()`. X11/Wayland winit setters unimplemented: unsupported. |
| `resize_increments_px` | `[u32,u32]`, each 1..=u32::MAX | absent -> no increments. Wayland unsupported; no portable enforcement/readback claim. |
| `theme` | `system` / `light` / `dark` (`system` resets to the host default) | absent -> winit `None` (host default). Host/decoration hint; no cross-backend theme observation. |
| `transparent` | bool | absent -> winit default `false`. Creation-only on X11; host hint only: software content remains opaque, not an alpha-rendering test. |
| `blur` | bool | absent -> winit default `false`. Wayland requires KDE blur protocol; macOS supported; X11/Windows `true` unsupported, `false` default no-op. |

```sh
run '{"v":1,"request_id":"level","op":"set","ids":["a"],"patch":{"window_level":"always_on_top","title":"topmost case"}}'
run '{"v":1,"request_id":"attention","op":"set","ids":["a"],"patch":{"attention":"informational"}}'
run --wait-ms 3000 --expect '{"a":{"focused":true}}' \
  '{"v":1,"request_id":"activate","op":"set","ids":["a"],"patch":{"focus":true}}'
run '{"v":1,"request_id":"normal","op":"set","ids":["a"],"patch":{"window_level":"normal","attention":"clear"}}'
```

Wayland has no client stacking query; winit exposes no native level/stacking
getter on any backend. Z-order query is **unsupported**, including X11 here:
an additional connection/property adapter is not needed for the set-only
fixture. No requested level is presented as observed stacking. Wayland
`request_user_attention` may use activation but cannot promise focus without
compositor support and valid activation-token/input context.

### API sweep exclusions and platform follow-ups (unchanged)

- X11 visual/screen selection and embedding: native-handle/renderer plumbing,
  not needed for owned tiler scenarios. Base-size hint adds little beyond the
  supplied min/max and increments.
- Wayland layer-shell is a different role, not a cheap winit toplevel option.
  Activation-token plumbing requires a real input context, not a manufactured
  background focus request. CSD theme remains only a preference.
- Icons/custom cursors, raw handles/graphics surfaces, IME, touch/gesture input,
  device capture/grab/warp, drag-resize/window menus: rendering/input-toolkit
  concerns or require physical input, not background tiler-test controls.
- Content protection: Linux winit no-op, not a useful Linux test witness.
- Windows follow-ups: menu/taskbar identity, skip-taskbar, general enable/disable,
  shadow/backdrop/corner/border/title styles. They need native compile/live
  coverage rather than a speculative Linux-only extension surface.
- macOS follow-ups: titlebar/full-size-content variants, shadow, first-mouse,
  tabbing/document-edited, simple fullscreen/Space behavior and borderless-game
  policy. They need native live coverage. Common controls use safe
  winit APIs; CI transport checks remain headless. Native macOS standalone
  coverage is listed above.
- Change history, elevated Windows instances and exclusive-mode selection stay
  deferred. Existing exclusive fullscreen still risks display-mode changes.

### KDE isolation evidence

Native Wayland and forced X11/XWayland were exercised without OmniTiler.
Raw replies and owned-window X11 properties were retained outside the repo;
accepted setters alone do not establish visible effects.

| Feature | Wayland | X11/XWayland |
| --- | --- | --- |
| Level | Non-normal unsupported | ABOVE/BELOW set; normal cleared both native hints |
| Focus | Request unsupported; focused state readable | Owned-window focus wait matched real readback |
| Attention | Info/critical forwarded, host-limited; clear unsupported | Urgency bit set and cleared natively; KWin `_NET_WM_STATE_DEMANDS_ATTENTION` persists on the inactive window until activation |
| Title suffix | Constructed title only, native readback unavailable | Sentinel title/class verified natively |
| Cursor visibility/passthrough | Accepted, no independent effect/readback proof | Same |
| Buttons / increments | Both unsupported | Buttons unsupported; native resize-increment hint verified |
| Theme / transparency / blur | Accepted hints, no visual/readback proof | Native dark-theme hint; transparency creation accepted/runtime refused; blur true unsupported |
| Override-redirect | True unsupported | Creation accepted, identity and close verified; redirect attribute unverified |
| Compact / resize wait / mismatch deadline | Passed; matched resize, timeout exited 1 | Same |

No visual alpha/blur/passthrough, resize-increment enforcement or foreign-window
restoration claim is made. Owned servers/windows/sockets/run directories were
cleaned; controller status remained down and compositor config hash/mtime
unchanged. See the [expansion record](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/live-fixture-api-expansion.md).

### KDE with OmniTiler active

Pick the [live guide](../../docs/live-kwin-testing.md)'s mode: isolated
(default) uses `just dev-on --scope-class OmniTilerTestWindow` on appended
desktops; real-session runs use unscoped `just dev-on`, which also manages
unrelated normal windows. Tear down with `just dev-off`.
Native Wayland and X11/XWayland integration exercised tiled admission/reflow,
fixed-size floats, native modes, decorations and backend-specific controls;
protected non-fixture geometry/state remained unchanged.

Fixture `request_id` and per-step journal cursors correlate intent with tiler
dispatches; `applied` is not native settlement. Use observed predicates for
completion. A client resize can match its predicate while leaving the tiler's
retained layout stale until the next subscribed host event. No request-correlated
history is implemented. See the [integration results and limits](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/kde-dev-scope-fixture-integration.md).

## Window identity and rendering

- Titles retain `OmniTilerTestWindow:<id>:<run-tag>`; optional `title` text
  is appended after a space, never substituted for identity.
- X11 `WM_CLASS` and Wayland `app_id` are both `OmniTilerTestWindow`.
  `APP_ID` is Linux-only; the macOS LaunchServices bundle above supplies
  `io.github.omnitiler.live-fixture` separately (direct executable launch does not).
- Snapshots identify each window with `id` (caller id), `pid` (server pid),
  `backend` (`x11`, `wayland`, `windows` or `macos`), `native_handle`
  (debug handle description), `title` (constructed full string) and
  `scale_factor` where known.
- Each window renders a header plus its full snapshot as JSON (every
  exposed field, unknown is null) plus the independently settable
  `description` (wrapped; scroll with Up/Down, PageUp/PageDown, Home;
  scrolling is unbounded and saturating).
- Host chrome only: normal decorations, title and borders. No custom hooks.

## Platform-specific feature how-to

`platform.rs` holds the extension pattern: creation-only X11 window type
`normal`/`dialog`/`utility`/`splash` via safe winit extension APIs, gated per
backend. A runtime change reports `unsupported` instead of recreating the
window. Follow this shape for every future action:

1. Add one catalog entry to `EXTENSION_ACTIONS` plus one `action_supported`
   gate for the backend it applies to; report unsupported everywhere else.
2. Keep host calls on the main (winit) thread behind the existing
   `Host`/`Capabilities` boundary in `win.rs`; never store raw handles beyond
   the owning window's lifetime.
3. New modules follow the repository unsafe rule (workspace forbids unsafe;
   only reviewed FFI roots allow it): prefer safe winit APIs; any raw OS
   call needs its own reviewed safe wrapper module, no plugin framework.
4. Security review per addition: validate inputs like `validate_id`, keep
   secrets out of logs/titles, keep the 1 MiB frame as the memory bound,
   and document observed-vs-configured-vs-unsupported exactly as this README
   does. Accepted is never proof of effect.

Worked example (shipped): `x11_window_type` maps the portable
`normal`/`dialog`/`utility`/`splash` to `winit::platform::x11::WindowType` at creation
(`platform::winit_x11_types`), gated by `action_supported(_, "x11")`; the
same creation-only shape covers `override_redirect`.

Raw-window-handle recipe (not implemented): for host features winit lacks
on the fixture's own already-created windows, resolve the owned handle on
the main thread with `window.window_handle()` (`HasWindowHandle`, raw-window-
handle 0.6 via winit's `rwh_06`) and match `RawWindowHandle`: `Win32` carries
the `HWND` (`hwnd`), `AppKit` carries an `NSView` pointer (`ns_view`, so the
`NSWindow` must be derived on the main thread), `Xlib`/`Xcb` carry the X11
window id (`window`, plus `visual_id`). Wayland yields a `wl_surface` pointer,
which cannot bypass compositor policy. A public protocol can supply an
explicit extension, as [with modal hints](#toggling-a-wayland-modal-dialog-set_modal).
Never accept opaque foreign handle strings over the wire: protocol ids name
owned windows only, and handles are resolved from the live owned `Window`
for the duration of one host call and never persisted. A new action needs a
protocol field, a `capabilities_for_backend` gate (unsupported elsewhere),
dispatch inside `win.rs`, a per-field outcome, and an honest readback (fresh
native `observed`, or a `configured` cache entry when no trustworthy readback
exists) proven by a unit test plus a live readback leg. Raw host calls live
in one minimal reviewed safe-wrapped module under the repository unsafe rule
(workspace forbids unsafe; only reviewed FFI roots allow it); depending on
raw-window-handle directly (beyond winit's re-export) is a new dependency and
needs the same review.

Windows cloak recipe (not implemented): cloaking/uncloaking owned fixture
windows for hidden-membership tests would use the public DWM API:
`DwmSetWindowAttribute(HWND, DWMWA_CLOAK, ...)` to write and
`DwmGetWindowAttribute(HWND, DWMWA_CLOAKED, ...)` to read back (the same
public read the repo already uses in `tiler-windows` `ffi::window::cloaked`),
with per-field outcomes and mask-readback honesty: a cleared mask is not
proof of visibility restoration. No cloak action exists in this crate; the
retired private COM spike did not establish fixture or game coverage.

## Platform status

- Linux (KDE): fixture-driven live evidence as listed above; live use stays
  under the [KDE guide](../../docs/live-kwin-testing.md).
- Windows: native standalone and fixture-only integrated live checks passed
  on both outputs, with 119 fixture tests, strict clippy and fmt. See the
  Windows evidence above; keep `--scope-exe tiler-live-fixture.exe` per the
  [Windows guide](../../docs/live-windows-testing.md#fixture-first-live-tests).
  CI run 39419800653 passed fixture build/tests/clippy; its Windows and Linux
  Rust jobs still failed on preexisting `tiler-macos` compilation errors.
- macOS: native standalone socket/window smoke passed, with 121 offline
  tests and strict clippy/fmt. The signed regular-policy fixture bundle now
  supplies bundle identity and launch date; read-only scope inspection
  classified its standard windows `Tile`. Fixture-scoped live tiling with
  the tap passed one-to-three admission, socket/native geometry, exact native
  focus, close/reflow and clean teardown. The guarded `fixture-leg` controller
  now covers documented chord and managed-workspace cases; this standalone
  smoke did not establish them. Direct launch still lacks bundle identity.
  See the macOS evidence above and the
  [macOS guide](../../docs/live-macos-testing.md#fixture-first-live-tests).
- Linux Rust `tiler-macos` failures (`AX_ATTRIBUTE_UNSUPPORTED`,
  `take_trailing_proof`) predate these changes; no action here.

## Honest host limitations

- Wayland: no outer/global position, no restore-from-minimize, no
  show/hide (`visible` requests report unsupported), and exclusive
  fullscreen is reported unsupported. Sizes and hints are negotiated with the
  compositor; decorations/min/max may stay cached rather than observed.
- Readbacks never echo the request: on Wayland fullscreen reflects the
  compositor configure; on X11 the winit fullscreen getter is a setter
  cache (written on the request path, never from window-manager events),
  so a set fullscreen there stays null (unknown) in `observed` while
  `configured` keeps the sent value. Windows fullscreen also remains unknown
  under the non-Wayland readback policy, even when native monitor-sized frames
  confirm its effect. Maximized comes from its getter; minimized/visible are
  optional readbacks with unknown staying null
  (Wayland minimize state is always unknown). Decorations, resizable and
  min/max hints have no cross-backend readback (cache only).
- Hints are physical pixels throughout (correct on high DPI); a `set`
  whose merged min/max hints contradict is rejected before reaching the
  host. There are no arbitrary geometry or batch-size caps: the 1 MiB
  frame already bounds request memory.
- Exclusive fullscreen needs a real display video mode, otherwise it is
  reported unsupported. `resizable=false` governs user resizing, not every
  programmatic change.
- KDE isolation checks exercised native Wayland and XWayland. X11 enforced
  min/max bounds on programmatic resize; Wayland accepted requests outside the
  hints, so hints are not a portable size clamp. X11 outer-position readback
  also differed from the request by a decoration offset. Keep both values.
- X11 exclusive fullscreen automatically selects the first enumerated video
  mode, not necessarily the current one. It can change the display mode; it
  was not exercised in desktop-preserving isolation checks. Borderless
  fullscreen was exercised on both backends.
- Description is local-only: it stays in `requested`, never `configured`.
- Transport is a private local endpoint with the same JSON-lines framing,
  nonce, request/event and absolute-deadline semantics on both transports:
  Unix socket files (mode `0600`) on Linux/macOS and owner-restricted
  named pipes on Windows (protected DACL granting access to the literal
  current-user SID plus `SYSTEM`, remote clients refused, first instance
  exclusive so a second server cannot hijack the name).
  An existing `--dir` is accepted only when it is already an owned private
  real directory on Unix (mode `0700`, rejected symlinks, never chmodded);
  on Windows `--dir` is only created/removed for run lifecycle and never
  enforces filesystem permissions. Fresh run dirs are created non-recursively
  (parents must exist). Preexisting socket paths are refused, never unlinked.
  The per-run nonce requires OS entropy (`getrandom`): startup fails clearly
  rather than falling back to a weak secret. Non-Windows/Unix socket
  platforms fail with an explicit unsupported error; macOS uses the Unix
   socket path (same as Linux). CI tests remain headless; native macOS
   standalone window coverage is listed above.
- If the pixel context fails, spawns are refused with an explicit error
  instead of producing blank windows.
- Runtime display libraries must be installed for live use (see `devenv.nix`);
  the binary links nothing at build time and only `dlopen`s at runtime.
- Logs go to stderr and never contain the connection nonce or description
  text. A `SIGINT` kill may leave the socket file behind; remove only the
  exact owned socket file (and the run dir when this run created it).
