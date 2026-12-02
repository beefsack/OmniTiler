# KDE active-border compositor overhead

## Scope and acceptance

Implement the KDE Wave 0 item from the [gaming verification protocol](../gaming-verification-protocol.md#41-mandatory-pre-measurement-code-prerequisites): unchanged chord input must not request a repaint; accepted appearance, accent and focus changes must still update the native border; repaint damage must be limited to changed scene items. Remove the forwarding-only screen paint override. Preserve native fullscreen/maximize protections, the existing presentation contract and the [live Appearance settings path](kde-live-appearance-settings.md).

## Approach

1. Extend the native effect tests and reproduce the fault before the fix. Keep the first chord observation distinct from later unchanged observations. Invalidate the cached KDE accent on Plasma's palette notification, and use KWin item damage wherever its item lifecycle covers the old and new bounds.
2. Run the Nix native effect (ASan/UBSan), native settings and module-boundary checks. Run an isolated, fixture-scoped live leg against the rebuilt effect in a private KWin compositor, collecting effect-side damage evidence for unchanged pointer motion and native before/after evidence for focus and configuration changes. This is a hot-path check, not the gaming battery's frame pacing or direct-scanout gate.

## Native red evidence

The existing `activeborderlogic_test.cpp` executable, built against Qt with baseline behavior extracted into the native test seam, reported `FAIL: !unchanged.evaluate`, `FAIL: !unchangedClear.evaluate`, and five failed cache/read-count assertions (`7 check(s) failed`). The extended CMake lifecycle check separately rejected the pre-fix `addRepaintFull` calls.

The [Plasma Colors KCM](https://github.com/KDE/plasma-workspace/blob/v6.8.3/kcms/colors/colors.cpp) writes its scheme using `KConfig::Normal` and broadcasts `GlobalChangeType::PaletteChanged`. A `KConfigWatcher` on the selection background alone misses that production path; changing a key using `kwriteconfig6 --notify` cannot stand in for the Colors KCM.
The private run reproduced the difference: `plasma-apply-colorscheme -a` updated `BackgroundNormal`, but the key-watcher build left 640 old-colour ring pixels, zero new-colour pixels, and zero damage. The effect now listens to the [Plasma palette broadcast](https://github.com/KDE/plasma-workspace/blob/v6.8.3/kcms/kcms-common.cpp) and reparses `kdeglobals` only when the invalidated cache is read. Non-palette notifications and effect reconfigure do not invalidate it.

## Live method and pre-fix control

Rebuilt the pre-fix effect from `f80f84a4` against KWin 6.8.3. An isolated controller, two fixture windows joined by title/PID to native UUIDs and frames, and a throwaway KWin process ran on a private Wayland socket and D-Bus. A test client delivered 48 pointer moves with no button or modifier changes after warm-up; native cursor readback confirmed the final position. GDB breakpoints counted effect callbacks, calls from the mouse callback to the underlay visibility evaluator, and effect-originated full or regional damage requests (including KWin item scheduling). Screenshots were sampled in the joined fixtures' logical frame coordinates.

Pre-fix: 48 motion callbacks, 48 visibility evaluations from those callbacks, no item damage, and two full repaint requests in the sweep interval, one each from `updateBorder` and `applyPresentation`, not directly from the mouse callback. Focus change and width 3→9 requested three and six full repaints respectively. The control exited with `dev mode: DOWN`; no user settings were changed.

## Live result

Rebuilt against the running KWin 6.8.3 ABI with `just build-native-effect` and repeated the private probe.

| Action | Effect-originated damage and visual evidence |
| --- | --- |
| 48 unchanged-chord moves | 48 motion callbacks, zero visibility evaluations from them and zero item, scene, regional or full repaint requests. Native cursor reached the requested endpoint without changing focus. |
| Focus the other fixture | Ring pixels switched from `[160,0]` to `[0,160]`; the accepted border subject matched the second fixture's native UUID. Three item and one scene damage calls, no full repaint. |
| Set border width from 3 to 9 | Accepted width and outset became 9; sampled ring pixels increased from 160 to 640. Three item and two scene damage calls, no full repaint. |
| Change KDE accent without restarting | Following the Colors KCM's save-then-notify order, wrote the private selection background without `--notify`, confirmed its readback, then emitted `org.kde.KGlobalSettings.notifyChange(ii)` with `(0,0)`. The same focused fixture showed zero old magenta pixels and 640 cyan ones; one scene damage call, no full repaint. |

The fixture desktop was removed and the controller stopped (`dev mode: DOWN`). This verifies the KCM notification contract, not an interactive KCM UI run. The Plasma 6.8.3 `plasma-apply-colorscheme -a` sample still left the old ring: its accent branch broadcasts before explicitly saving the new settings, unlike the Colors KCM. The CLI ordering issue is tracked for upstream follow-up; there is no timer or polling workaround.

This probe counts effect work, not total compositor repaint rate or frame pacing; the gaming verification battery remains separate.

## Integrated offline verification

- Nix `native-effect-tests` (ASan and UBSan): 38/38, including the native active-border regression and CMake lifecycle checks.
- Nix `native-settings-tests`: 27/27; `module-boundary`: passed. All three were built via `devenv shell --impure -- nix build --no-link -j1 --cores 4 --keep-going --print-build-logs`.
- `devenv shell --impure -- npm test --prefix kwin`: 1,491 passed, zero failed, one skipped.
