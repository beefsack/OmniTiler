# Focus-arrival integration coverage

Restore the four checked-broker focus-arrival cases without changing their
assertions or the focus behavior they protect. The earlier
[CI gap closure](ci-gap-closure.md) found all four cases failing because seeded
native desktops did not bind.

Trace fixture and binding changes in Git and compare them to the world
contract and real producer data. Verify all four cases with
`devenv shell --impure -- cargo test --locked -p omnitiler --test focus_arrival`,
then run `devenv shell --impure -- cargo test --locked --workspace --exclude tiler-macos`
and remove the resolved backlog entry.

This was a stale fixture, not a workspace-binding regression. `dc6bed10` made
detached-view facts required in the v4 decoder; `8e27d87e` updated the
[contract](../../porting/world-contract.md#native-observation) and active
fixtures but missed this test's inline report. The decoder held the native and
window rows as `invalid-fact`, so no native binding could be established.
The seed now matches KDE's readable desktop observations (`currentKnown:true`,
`detachedCurrent:null`) and ordinary window facts (`detachedSurface:null`).
No production code or focus assertions changed.

The targeted locked test reproduced four failures at `logical_for_bind` before
the repair and passed all four cases afterward.

The first workspace run passed the focus-arrival binary but found sibling
broker seeds affected by the same required-field cutover. Those repairs also
unmasked one stale N5 refusal expectation. The `9b58bd01` iconic-send change
deliberately distinguishes known retained members from unknown lifetimes.
Both non-foreground members still refuse with no transfer, focus work or
membership change; the test now pins the exact refusal for that case and
checks that the lifetimes were retained before the send.

The final locked Linux workspace run (excluding `tiler-macos`) passed 4,566
tests, including all four focus-arrival and all 13 N5 cases.
No product or contract decision changed.
