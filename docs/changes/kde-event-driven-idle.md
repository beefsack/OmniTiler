# KDE event-driven idle paths

J1 removes recurring tray publications and `kwinrc` checks, compositor-thread D-Bus owner round trips, cursor event delivery during focused fullscreen, and retained scene parenting of an untracked border. Scope is KDE; the future Settings backend is not part of this change.

- Tray state remains authenticated against the receive-ordered KWin owner. Recovery must seed the replacement tray without waiting for a workspace or settings event; loss must not leave trusted stale state. Equal-revision identical replay and conflict revocation remain distinct.
- Read relevant KWin configuration safely in Rust and watch the containing directory so atomic replacement refreshes the tray. The reader is reusable by Settings.
- Seed native owner caches asynchronously and keep them current on owner changes. Follow native focus and fullscreen edges, not pointer motion, to disconnect/reconnect focus-follows-cursor. Unparent an untracked border.

### Verification

- Rust tray/config tests cover receive-ordered owner loss, failed startup owner capture followed by an authenticated publication, and atomic settings replacement. KWin tests cover event-only publication, restart resync, and detaching pointer motion during fullscreen. Six host-matched native tests passed, with ASan/UBSan on the standalone test binaries.
- On live KDE, the tray remained Active after 32 seconds without input. A fixture workspace toggle changed the menu; switching to a second fixture workspace showed that workspace's state. Atomic replacements of a private `kwinrc` set and cleared the conflict badge and menu warning. Restarting the tray without workspace input recovered the current state; D-Bus monitoring saw one startup `/KWin reconfigure` from the replacement tray and no repeats in the following 12 seconds. After replacing Planner without reloading the script, the next fixture window event triggered discovery of the replacement generation; the menu still reflected the current workspace, and the next toggle worked.
- Removing the application polls reduced aggregate voluntary context switches over 12 seconds from **181 to 24** in the tray and from **32 to 24** in Planner.

The [approved lifetime-based freshness decision](../decisions/settings.md#tray-ownership-and-status) preserves last authenticated state without elapsed expiry. An unchanged KWin owner does not prove that the script has not unloaded or wedged.
