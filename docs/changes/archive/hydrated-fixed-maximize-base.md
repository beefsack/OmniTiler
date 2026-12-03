# Hydrated fixed override beneath native maximize (D8.3)

The approved [durable maximize policy](../../decisions/layout-and-admission.md#fixed-size-d7-durable-maximize-base)
now works in shared core under both values of `core.born_maximized`. No
adapter, wire, or durable record format changed. Native R-SPC-13 remains TBD.

The `float:false` record was already available to classification before tile
admission. Unreadable hints held the override out of admission; readable hints
that no longer proved a fixed size removed the suppression signal, so a
post-bootstrap first sighting could clear native maximize. The classifier now
keeps that suppression and reserves the tiled base for an effective override
beneath proven native maximize without granting a frame write.

The offline regression keeps the same logical leaf through hint loss and
restores into the reservation on unmaximize. It also covers a maximized first
sighting after startup and hydration with unreadable hints. Automatic fixed
windows stay slotless in both modes; non-fixed Q3 admission is unchanged.

The isolated Linux gate passed: formatting, strict Clippy, workspace tests,
macOS library and Linux-filtered integration tests, KWin tests, native-effect
shell checks (204), and portable core. Frozen fixture hashes matched.
Removed only the Wave 1 D8.3 backlog entry.
