# Windows GUI-subsystem recipes (PowerShell). Imported by the root justfile.

# Bounded lifecycle smoke: build, stop old fixed payload, launch run --seconds 600 via Explorer, poll ready, return.
lifecycle-smoke *mode:
    pwsh -NoProfile -File scripts/windows-dev.ps1 -Action lifecycle-smoke {{mode}}

# Foreground dev session: normal user tiling (tile --user-start) via the Explorer broker.
# Forwards Mode (""|verbose|trace, only trace adds --trace) plus raw TileArgs; the script
# assembles final args, streams the owner log until exit, and cleans up in try/finally.
# Each dev run copies the payload into a fresh GUID dir under target/windows-dev;
# stop resolves that payload via the session pointer (current-dev-payload.txt).
[continue]
dev mode="" *args:
    pwsh -NoProfile -File scripts/windows-dev.ps1 -Action dev -Mode "{{mode}}" -TileArgs "{{args}}"

stop:
    pwsh -NoProfile -File scripts/windows-dev.ps1 -Action stop

# Normal tiling/workspaces require explicit --user-start. For live
# verification, scope the owner as documented in docs/live-windows-testing.md.
tile *args:
    pwsh -NoProfile -File scripts/windows-dev.ps1 -Action tile -TileArgs "{{args}}"

tile-stop:
    pwsh -NoProfile -File scripts/windows-dev.ps1 -Action stop

# Offline seam check for the reusable live-test library (no live effects):
# parser + required/forbidden seam assertions after any lib edit.
live-lib-check:
    pwsh -NoProfile -File scripts/windows-live-lib-check.ps1

# Offline seam check for the fixture-only world-stress runner (no live
# effects): parser plus required/forbidden seam assertions after any edit.
world-stress-check:
    pwsh -NoProfile -File scripts/windows-world-stress-check.ps1

# Offline parse walk plus fault-injection mock for the world-stress runner:
# no owner, fixture, or window effects.
world-stress-mock:
    pwsh -NoProfile -File scripts/windows-world-stress.ps1 -Mock
    pwsh -NoProfile -File scripts/windows-world-stress.mock.ps1

# Fixture-only native world-stress leg over the normal `tile` loop
# (physical, medium, fixture scope only). Never runs by default. Needs an
# explicit case or the default duo case runs:
# `just world-stress -Case test-fixtures/world-stress-trio-churn.json`.
# Out-of-hook cleanup: `just world-stress-stop <run_dir>`.
world-stress *args:
    pwsh -NoProfile -File scripts/windows-world-stress.ps1 -Live {{args}}

# Out-of-hook recovery for the stress leg; works from a separate shell with
# the exact printed RunDir.
world-stress-stop run_dir:
    pwsh -NoProfile -File scripts/windows-world-stress.ps1 -Stop -RunDir {{run_dir}}

# Offline fault-injection mock for the reusable live-test library: all
# live-API functions are shadowed, files stay in a fresh temp dir.
live-lib-mock:
    pwsh -NoProfile -File scripts/windows-live-lib.mock.ps1

# Native settings window (tray icon unaffected): build then launch via the Explorer
# broker like dev/tile. Close the window to finish; nothing is applied on close.
settings:
    pwsh -NoProfile -File scripts/windows-dev.ps1 -Action settings
