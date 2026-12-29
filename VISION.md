# Vision

This is goal input for the project. It is not a governance document: active
decisions live in [docs/decisions.md](docs/decisions.md), durable trade-off
principles in [docs/principles.md](docs/principles.md).

## Purpose

Provide a faithful, jank-free auto-tiling experience for users of COSMIC, Hyprland and Sway when they need to use a different OS/DE/WM, such as KDE Plasma, GNOME, Windows or macOS.

## First-Class Requirements

Auto tiling, window and group highlights, keybinds, panels, and workspace
support are all first-class requirements. None is an optional extra.

## Configurability

Fully configurable. Users of tiling window managers generally run custom
configurations and expect to keep them.

## Simplicity

The end product and codebase should be simple, sensible, unsurprising,
uncontentious, and easy to learn and understand. Prefer boring, readable,
maintainable engineering over cleverness or unnecessary machinery so OmniTiler
is predictable to use and straightforward to evolve.

## Performance And Responsiveness

OmniTiler must feel instant and jank-free during ordinary desktop use, not only
while gaming. Keep the UI and event loop responsive and non-blocking, perform
host updates concurrently and asynchronously wherever the host allows, and apply
only the latest desired world state rather than replaying stale intermediate
work.

## Faithfulness Versus Jank

Sometimes being faithful introduces jank. That trade-off is a subjective
decision owned by the project owner. Where it is inexpensive to do so, expose
the choice to the end user so they can configure towards faithfulness or
towards minimising jank.

## Reliability

Reliability is non-negotiable. The project must avoid crashing or silently
stopping working, including across:

- sleep and wake
- plugging and unplugging outputs
- resolution and scaling changes
- full-screen applications
- changes to underlying configuration that affect this project

When OmniTiler does fail, the desktop must stay usable. Prefer failing open: let go of the affected scope so windows stay visible, movable and focusable, and input and shortcuts return to the host. Fail closed only in rare cases where letting go would cause harm, break other system functions or leave a worse state, or where the platform forces it.

Failing open is a safe holding state, not permanent abandonment. OmniTiler must also recover from open failures whenever conditions allow - restoring failed windows, scopes or components back to normal management, and cleanly recovering orphaned or disrupted state after crashes or transient host faults.

## Gaming And Full-Screen Applications

OmniTiler manages full-screen windows like any other window: they belong to workspaces and the user's explicit actions apply to them. It must never degrade them. A full-screen window, exclusive or borderless, is never tiled, resized, refocused, overlaid with borders, highlights or panels, or has its input intercepted unless the user asks. Nothing OmniTiler does may look like cheating to anti-cheat systems. Any window that isn't full-screen is an ordinary window, whatever the app.

Full-screen windows can be restored and made full-screen again, and the user can switch to and from them like any other window. Use the same keys and avoid special cases beyond the safety rules above.

The target is aspirationally zero performance impact. Where a platform makes
zero impossible, the residual cost must be provably minimal and imperceivable,
and the project must be able to demonstrate what that cost is.

## Rust First

Maximise Rust across the project and minimise other languages strictly to where
a platform makes a thin shim unavoidable or where using Rust would be
objectively harmful. Share and reuse code as much as possible across both the
target tiling window managers being emulated and the underlying host OS/DE/WM.

Write safe Rust and avoid unsafe Rust as much as possible. Where unsafe Rust is
unavoidable, prefer isolating it inside a well-maintained external dependency;
where project-owned unsafe code is required, confine it to an absolutely minimal
module behind safe APIs.

## One Core

Behaviour is decided once, in a shared, platform-independent core: it owns the
desired world state and as much shared functional state as possible, so every
platform behaves the same. Platform-specific features or constraints reach the
core only as platform-neutral capabilities, flags and options, never as
platform-specific logic inside the core. Because the core and world contract
are mission-critical shared infrastructure for every platform, their
correctness, simplicity, performance and stability take precedence over working
around any single host's fragile actuator; capabilities and contract extensions
enter core only when they model a clean, general concept that keeps the shared
state machine small and verifiable.

The core publishes complete desired world state updates; platforms stay thin,
apply only the latest world update and drop superseded intermediate updates.
Converging the host to the latest world update keeps the platform consistent
with core and is the primary way drift is corrected. Narrow exceptions where a
platform acts without a core round trip exist only where the round trip would
cause visible jank or a real performance cost, and even then the platform only
applies or vetoes; it never decides.
