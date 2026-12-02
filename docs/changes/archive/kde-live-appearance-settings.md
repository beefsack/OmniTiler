# KDE live Appearance settings

## Scope and acceptance

KDE Appearance changes to border enable, width, gap and radius, and underlay enable and extension must affect the next presentation without restarting the tiler or effect. Preserve normal visual eligibility, native theme/color handling and the [v4 settings ranges, defaults and underlay sentinel](../../porting/world-contract.md#settings-values). No second settings channel or change to the v4 world format.

## Approach

Trace the shared KDE settings UI/config through reload, v4 settings and presentation, then the native effect's application and repaint. Reproduce at the script and native boundaries before changing production code. Verify the complete Node suite, KWin typecheck, frozen fixtures, native effect and native settings checks, and module boundaries. Check each setting in an isolated, fixture-scoped live session, using no writes to the user's stored settings; preserve the original live values and restore any temporary overrides.

## Diagnosis and red evidence

The backlog states the failure; the v4 settings contract defines its intended timing. The four existing numeric KCM controls saved values and requested effect reconfigure. The effect published gap, width and extension as native facts, but v4 no longer consumes the old computational values from capture reports. Radius did not ride the native facts. Both enable settings existed in the shared catalog but had no KDE controls or config keys. The script's connection settings omitted all six, so the core published defaults. Native painting correctly used the core's width, outsets and radius and its underlay geometry rather than independently expanding the frame from KConfig.

- Node, fixture-first: 20 passed and 3 failed. The settings snapshot assertion showed all six keys absent, live width was `undefined !== 3`, and the effect-facts forwarding test saw `undefined` instead of `true`.
- Nix `native-effect-tests`, fixture-first: `95% tests passed, 2 tests failed out of 38`. The KCM tests found neither `kcfg_BorderEnabled` nor `kcfg_UnderlayEnabled`; the facts test failed on the missing `radius` field.

## Fix and offline verification

The effect publishes the configured appearance as one complete native facts snapshot. The script forwards it at startup and on changes through the existing revisioned v4 settings request; invalidation and chord-only updates do not resend unchanged settings. Core presentation remains the sole source of geometry and eligibility for native painting.

- KWin Node suite: 1,490 passed, none failed, one skipped. KWin TypeScript and frozen-fixture hash checks passed.
- Native effect: 38/38; native settings: 27/27; module-boundary check passed.
- KDE settings exporter: 14/14, including byte-exact generated descriptors.

## Live evidence

Loaded the rebuilt native effect against matching KWin 6.8.3 on Wayland, using a private compositor only for ABI-bound delivery. The fixture-scoped controller and two fixture windows ran on an appended desktop. Joined both fixture titles and PIDs to their native UUIDs and frames. Changed one key at a time in the private effect group and invoked the same effect reconfigure call as the KCM; each row below combines broker presentation, an accepted native setter and screenshots of the fixture output.

| Setting | Observed change |
| --- | --- |
| Border width | 3 → 9 logical px; outer outset 3 → 9 and magenta ring thickened. |
| Border gap | 0 → 7 logical px with width still 9; outer outset 9 → 16 and ring separated from the frame. |
| Border radius | 6 → 22 logical px at unchanged outset and width; ring corner pixels changed. |
| Border enabled | On → off; accepted setter `bvis=0` and magenta ring pixels fell to zero. |
| Underlay extension | During the same focused fixture move, sentinel −1 → 24; outset 25 → 40, changing the outer rect `[15,15,610,450]` → `[0,0,640,480]` and growing the green underlay. Both setters had `uvis=1`, two members, and `move=1`. |
| Underlay enabled | On → off during that move; accepted setter `uvis=0` and green pixels fell to zero. |

The fixture exited, the appended desktop was removed, and `just dev-status` reported `dev mode: DOWN`. The user's stored settings were never written.
