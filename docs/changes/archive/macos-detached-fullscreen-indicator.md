# macOS indicator during detached fullscreen

Keep the macOS workspace indicator usable while a fullscreen window is focused, including on one display. The required `nonOverlayPager` handshake capability describes the pager host, not suspension policy. macOS declares it; KDE and Windows declare false. Core keeps only the logical workspace ring for a capable suspended output; decorations and miniatures stay suspended. When a detached Space is current, no row is Desktop-current in core and the fullscreen SID never becomes a ring entry.

In `all`, keep live bound Desktop rows usable, even without a unique logical Home. In both indicator modes, paint only a uniquely proven retained Home as current for display; it does not authorize native writes or identify the covered Desktop as current. A stale detached reply during the transition to Desktop must not hide other output groups. Existing click routes, including grouped Mission Control, stay unchanged. Split View selection and OS menu-bar auto-hide are out of scope.

The signed diagnostic isolated the omission: Entry initially retained both groups before the fullscreen member was observed as foreground; after exact foreground was observed, the first group vanished. Away worked; Return rejoined the exact fullscreen surface to Home, but the focused-fullscreen reply still omitted its pager screen. Offline replay reproduced the missing group. A speculative AX mode override did not fix Return and is not part of the correction.

Verify required capability wiring and parity for overlay hosts, truthful unmanaged and borderless foregrounds, and an unfocused detached member alongside a focused second output. Verify same-reply highlighting, the unhomed and stale grouped transition, and the controller's stricter Entry and Redundant oracles. Signed acceptance requires both groups at focused Entry and post-Redundant, exact Away and Return with the other display unchanged, independent exact Return focus, no member writes or border shows, clean worker shutdown and owned fullscreen retirement, and independent before/after restoration. Physical clicks, menu-bar pixels and crowding are separate.

## Accepted evidence — 2026-11-29

The signed, fixture-only keyboard acceptance completed once. Both groups were present at focused Entry, after the redundant selection, on Away, and on Return. Dispatch counts were 0, 1, and 1; the non-target output was unchanged. An independent direct focused-window read proved the original member on Return without activation. The audit found no fullscreen-member writes, no border shows and no failed workers. Shutdown was clean, the owned fullscreen Space retired, and independent before/after reads proved restoration without fixture residue.

Core, protocol, Windows host and macOS library tests passed; macOS clippy matched baseline. The KWin expectations corrected eleven stale v4 wire assertions. Its remaining rapid-return focus assertion also fails on unchanged `main` and was left alone. Physical clicks, painted appearance and menu-bar crowding remain unverified.

For a new signed run, use the [consolidated `detached-fullscreen` procedure](../../live-macos-testing.md#detached-fullscreen-regression). The evidence above predates the paired arm.
