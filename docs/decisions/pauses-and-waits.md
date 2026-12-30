# Pauses and waits

Every place where OmniTiler pauses, suspends or waits, kept so that each one can eventually be removed. The rule is in [Efficiency](../principles.md#efficiency).

Maintenance rule: add a row in the same change that adds a pause or wait, link here from the code, and delete the row when the pause is removed. A row without a platform shortcoming is a violation to fix, not an exception. Review the list whenever the project is audited against [VISION.md](../../VISION.md) and the [principles](../principles.md).

This list is incomplete until the [first audit](../backlog.md#pauses-and-waits-audit) is done. A pause missing from it isn't approved.

## Exceptions

| Pause or wait | Hosts | Platform shortcoming | Without it | Ends when | What would let us remove it |
| --- | --- | --- | --- | --- | --- |
| Tiling and tiler shortcuts pause while displays change (`pauseHotplug`, `gnome/src/capture-loop.ts`) | GNOME | GNOME announces a display change (`monitors-changed`) separately from the display details OmniTiler reads from `DisplayConfig`, so those details can be out of date. | Windows would be placed using the old display layout. | A capture using fresh display details is accepted. The first change starts one 5 s limit. After it, complete details resume tiling in the same session, details that leave out a connected display restart the session, and missing details keep tiling paused until they arrive. Further changes after the limit don't start another one. | GNOME delivering complete display details with the change signal, or a way to read them in the same turn. |

## Violations to remove

| Pause or wait | Hosts | Why it isn't an exception | Status |
| --- | --- | --- | --- |
| Focus follows cursor pauses while a fullscreen window has focus (`cursor_game_paused`, `crates/tiler-core/src/world_cursor.rs`) | All | No platform shortcoming. No Tier 1 tiler pauses here ([R-MOU-05](../spec/reference-outcomes/mouse.md#r-mou-05-hover-between-a-fullscreen-window-and-another-output)). | Removal approved, User 2026-12-30; in the [backlog](../backlog.md#fullscreen-hover-pause). |
| Cursor warp pauses while a fullscreen window has focus (same function) | All | None recorded. Tier 1 behaviour not yet checked. | Check Tier 1, then decide. |
