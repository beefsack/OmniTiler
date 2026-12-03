# Gaming

### Anti-cheat mechanism limits
- Decision: interact with other processes only through host window-management mechanisms; never inject code or access process memory. Synthetic input is prohibited except for two narrow documented cases:
  1. macOS Dock Space gestures and title-bar drags for [macOS native Space switching or sends](macos.md#managed-native-spaces-input-and-transfers).
  2. Windows Start-menu release masking via `SendInput` unassigned key `0xE8` (`vkE8`, User 2026-12-02, D4.1): fires strictly when an explicitly bound `Win` chord is pressed and consumed (including over fullscreen games per [Gaming Compatibility](../principles.md#gaming-compatibility)), so releasing `Win` does not open the Start menu. Ordinary focus switches (`prime_foreground_key(0xE8)`) must emit zero `SendInput` (audit/eliminate or strictly retry-gate only if `SetForegroundWindow` fails).
  Around fullscreen windows, both exceptions follow the shared [fullscreen-state rule](#fullscreen-state-based-protection) and [fullscreen workspace and layout actions](window-state.md#fullscreen-workspace-and-layout-actions), the same rules KDE follows.
- Why: anti-cheat false positives put user game accounts at risk; documenting the exact `0xE8` release-mask boundary keeps Windows `Win` chords usable while eliminating unsolicited synthetic input on focus changes.
- Rejected: blanket `SendInput(0xE8)` priming on every ordinary focus switch, or silently masking `Win`-up outside documented limits.
- Assumes / revisit if: these mechanisms are those anti-cheat systems flag; verify zero `OpenProcess` on game PIDs and zero unsolicited `SendInput` during the pre-0.1 Gaming Verification Battery (Legs G1-G4).
- Status: active, 2026-11-27; Windows `0xE8` boundary clarified 2026-12-02 (D4.1).
- Evidence: User 2026-11-27, User 2026-12-02 (D4.1); [fullscreen-state rule](#fullscreen-state-based-protection), [fullscreen workspace and layout actions](window-state.md#fullscreen-workspace-and-layout-actions), [R-INS-06, Ours KDE](../spec/reference-outcomes/insertion.md#r-ins-06-explicit-selection-discriminator-fresh-fullscreen-leg), [Gaming Compatibility](../principles.md#gaming-compatibility), [interface review](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/core-interface-review.md).

### Pre-0.1 gaming verification thresholds and tooling
- Decision (User 2026-12-02, GD.1-GD.2): adopt quantitative 0.1 gaming pass/fail thresholds (OmniTiler CPU <= 0.5% of 1 core, compositor delta <= +1.0%, steady wakeups <= 2.0/s, 1000 Hz sweep wakeups <= 5.0/s, p50 <= max(+1.0%, +0.10 ms), p99 <= max(+2.0%, +0.25 ms), 1%-low FPS drop <= 2.0%, 0 periodic spikes, 100% Wayland direct scanout / Windows Independent Flip, Windows `WH_KEYBOARD_LL` p99 <= 50 us, 0 unauthorized `OpenProcess`/`SendInput`) and list optional user-installed Windows `PresentMon`/`Procmon64` and host-side Linux `MangoHud` outside `devenv.nix` ([gaming verification protocol](../changes/gaming-verification-protocol.md)).
- Decision (User 2026-12-03): run [G1-A](../changes/gaming-verification-protocol.md#21-part-g1-a-automated-static-symbol--api-guardrail-in-ci) in CI as a shrinking ratchet. The baseline names each existing violation by exact rule, file, symbol and count, with the backlog item that removes it. New and stale entries fail; `node scripts/check-anti-cheat.mjs --strict` requires zero violations for 0.1.
- Reject new ordinary foreground priming until D4.1 removes it or proves a retry-only site after failed native focus. Reject Windows DWM writes unless the exact non-cloaking attribute is proven; read-only queries are unaffected.
- Status: active, User 2026-12-02 (GD.1-GD.2).

### Fullscreen-state based protection
- Decision: Fullscreen windows (exclusive and borderless-windowed fullscreen, games included) are managed workspace members. The user can restore them, make them fullscreen again, and switch to and from them. Normal keys and actions apply; explicit workspace switches dispatch even with fullscreen on any output. Automatic actions and sends retain their safety fences. Without an explicit request, never tile or overlay a fullscreen window, intercept its input, or write its frame, show state, focus, stacking or native workspace membership. A windowed game is an ordinary window.
- Why: protect fullscreen state and avoid unasked interference without treating game identity itself as a safety state.
- Rejected: blanket treatment of every game as protected regardless of fullscreen state.
- Assumes / revisit if: host fullscreen facts distinguish fullscreen from windowed state; existing fullscreen safety gates remain authoritative.
- Status: active, 2026-11-01; normal actions and workspace dispatch clarified by User 2026-11-27.
- Evidence: [Gaming Compatibility](../principles.md#gaming-compatibility), [R-MAX-07](../spec/reference-outcomes/maximize-fullscreen.md#r-max-07-captionless-full-monitor-cover), [R-OUT-11](../spec/reference-outcomes/multi-output.md#r-out-11-directional-focus-between-fullscreen-or-maximized-outputs).

### Xbox-mode pause and release gate
- Decision: If a documented Microsoft Xbox-mode signal becomes available, pause automatic tiling and window effects while remembering windows/workspaces for restoration. Decision (User 2026-11-28): no blanket pause of explicit OmniTiler shortcuts; leave OS-owned shortcuts with the host. Do not use cloak/foreground heuristics; automatic pause remains unimplemented without signal. Alternate Game Bar access over fullscreen game is a later experiment after parity/correctness. Windows release gate after multi-output includes Win+G/F11 containment review, Xbox detection and M16 100ms pump-cost measurement; P0 label does not schedule it now.
- Why: keep ordinary commands available without taking host-owned shortcuts or imposing automatic writes.
- Assumes / revisit if: the fullscreen-state rule and its uncertainty fallback remain in force; alternate keyboard/mouse access remains later work.
- Status: active, 2026-10-10; explicit shortcuts clarified 2026-11-28.
- Evidence: [gaming coexistence](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/windows-gaming-coexistence.md).
