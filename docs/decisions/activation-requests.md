# Activation requests

### Hidden-window activation default
- Decision: unsolicited activation request from existing window on hidden workspace defaults to `Mark urgent only`: mark urgent without switching workspace or changing focus where OmniTiler owns outcome (Windows). This reverses tentative `Switch and focus` default; Hyprland, i3, sway Tier 1 agree against COSMIC.
- Why: not recorded.
- Assumes / revisit if: no request-vs-selection classification choice is recorded; explicit user selection (Alt+Tab/taskbar) is separate. INS-07 no-steal applies to inactive-workspace tiling admission, not existing-window activation.
- Status: active, 2026-10-13
- Evidence: [approval](../research/release-0.1-triage.md#user-decisions-2026-10-12), [requirement](../spec/functional-spec.md#activation), [reference evidence](../spec/reference-outcomes/activation.md#r-act-01-hidden-window-sends-an-unsolicited-activation-request).
- Amendment (User 2026-12-24): GNOME tiler-owned mode differs; see GNOME tiler-owned activation.

### Windows OS-permitted activation during fullscreen
- Decision: in `Switch and focus`, honor OS-permitted activation even while fullscreen window/game is foreground; no tiler gaming guard downgrades it to urgency-only. This supersedes earlier Windows guard-in-both-modes wording. `Mark urgent only` default and non-permitted requests unchanged; Windows only. KDE native exception/no-guard policy unchanged.
- Why: Windows itself permits activation; adding guard risks suppressing legitimate activation.
- Assumes / revisit if: consequence is workspace switch hides game's workspace, more than plain Windows; real-game check required and not established. Setting's help must explain this behavior. Review KDE applicability when designed; no KDE setting decision. Deferred to post-0.1 alongside the `Activation request` setting (User 2026-12-02, D8.3): 0.1 keeps the safe `Mark urgent only` default on Windows.
- Status: deferred to post-0.1, User 2026-12-02 (D8.3; originally approved 2026-10-16).
- Evidence: [activation verification](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/archive/windows-d27-activation-verification.md), [R-ACT-01](../spec/reference-outcomes/activation.md#r-act-01-hidden-window-sends-an-unsolicited-activation-request).

### Urgency presentation and future setting
- Decision: hidden-window urgency marks workspace urgent in planned Windows indicator, cleared on visit; until then native Windows behavior only. Post-0.1 `Activation request` options: `Mark urgent only` default (tooltip Hyprland, i3, sway) and `Switch and focus` (tooltip COSMIC, xmonad). Use functional names/options; WM names only in tooltips. Retained in P2 settings follow-up. No new urgency UI is adopted here.
- Why: not recorded.
- Assumes / revisit if: setting implementation remains post-0.1; no existing shipped activation tooltip needs editing before implementation.
- Status: active, 2026-10-17
- Evidence: [activation requirement](../spec/functional-spec.md#activation), [reference evidence](../spec/reference-outcomes/activation.md#r-act-01-hidden-window-sends-an-unsolicited-activation-request).

### KDE native activation exception
- Decision: accept KWin native activation as KDE host exception. Valid-token / FromTool / allowed-X11 requests for hidden-desktop window switch desktop and focus natively; missing/stale-token requests are marked demand-attention by KWin. OmniTiler converges and never intercepts, reverts or suppresses KWin activation. KDE gaming guard is none; rely on KWin input-freshness gating (token serial/X11 user time). Requests during active play are expected mark-only; idle-game and pager/taskbar switches follow native behavior as without tiler.
- Why: alternatives are complex hacks, maintenance burden and add jank.
- Assumes / revisit if: KDE D27 is verification-only, no longer blocked; source trace complete but native outcomes TBD. Real-game must-pass covers active/idle/paused play; expectation is not evidence. Reopen only if real switch-away during active play observed.
- Status: active, 2026-10-13
- Evidence: [KWin D27 trace](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/research/d27-kwin-activation-trace.md), [activation requirement](../spec/functional-spec.md#activation).

### GNOME tiler-owned activation
- Decision: in GNOME tiler-owned mode, when GNOME accepts a focus request for a window on a hidden workspace, its display switches to that workspace and focuses it. OmniTiler relies on GNOME's own check that the request is recent; a stale request does not switch. There is no extra protection for fullscreen windows, matching the KDE native activation exception.
- Why: GNOME reports the user's own picks and app requests the same way, so refusing requests would also break links, notifications, docks and app shortcuts. During keyboard and mouse play, most background requests are already stale.
- Rejected: `Mark urgent only` in this mode; allowing requests over fullscreen only while GNOME's own interface is open; patching GNOME Shell.
- Assumes / revisit if: mouse movement and controller input do not count as recent input, an X11 request without a timestamp counts as fresh, and an X11 app can update its own activity time. Check a real game, including controller play, before the mode is on by default. Reopen if a game is interrupted during active play, or if Mutter exposes who made the request.
- Status: active, User 2026-12-24.

### Urgency mark/clear scope
- Decision (REQ-ACT-02): product-owned urgency mark/clear is deferred beyond 0.1, decided under the standing Tier 1 alignment rule (User 2026-11-13). No urgency state, wire fields, UI or native mark/clear override is added for 0.1. Preserve KDE native activation ownership and the earlier Windows native-only behavior until the planned indicator; that indicator's cleared-on-visit decision is unchanged.
- Why: existing post-0.1 triage and urgency-presentation decisions already leave this native. Latest Hyprland, i3 and sway clear per-window urgency on focus, while COSMIC retains workspace urgency on same-workspace focus; these are evidence for later product behavior, not a reason to invent a currently absent marker or claim native parity.
- Boundary: the deferral is normative; future product marker lifetime and clear timing remain unselected. This does not defer, amend or claim completion of REQ-ACT-01. No new assumption or setting is adopted.
- Status: active scope decision, 2026-11-13; no runtime change. Native visible mark/clear journeys remain TBD on all adapters.
- Evidence: [R-ACT-02](../spec/reference-outcomes/activation.md#r-act-02-urgency-marker-set-then-user-focuses-the-window), [existing urgency presentation](#urgency-presentation-and-future-setting), [0.1 triage](../research/release-0.1-triage.md), [batch 2](https://github.com/beefsack/OmniTiler/blob/aae24f855d3bb0aea2bd6c56064c6d2fdcb66215/docs/changes/c9-product-evidence.md#requirement-batch-2-focus-and-attention-2026-11-13).
