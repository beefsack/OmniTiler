import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { describe, it } from "node:test";

const read = (path: string): string => readFileSync(path, "utf8");

const effectHeader = read("native-effect/activewindowborder.h");
const effectImpl = read("native-effect/activewindowborder.cpp");
const dedicatedBus = read("native-effect/dedicatedbus.h");
const cmake = read("native-effect/CMakeLists.txt");

function extractBody(body: string, marker: string): string {
    const start = body.indexOf(marker);
    const end = body.indexOf("\n}\n", start);
    if (start < 0 || end <= start) {
        throw new Error(`Cannot locate native body: ${marker}`);
    }
    return body.slice(start, end + 3);
}

describe("presentation native static contract", () => {
    it("exports the presentation setter and keeps display hide separate from stream reset", () => {
        // docs/decisions/kde.md#native-effect-packaging-and-version-pin;
        // docs/spec/reference-outcomes.md:6942, Focus clear races old native paint.
        assert.match(effectImpl, /\bQ_SCRIPTABLE void SetPresentation\(const QString\s*&\s*\w+\)/);
        for (const slot of ["ClearPresentation", "HidePresentation"]) {
            assert.match(effectImpl, new RegExp(`\\bQ_SCRIPTABLE void ${slot}\\(\\)`));
        }
        const hide = extractBody(effectImpl, "void ActiveWindowBorderEffect::hidePresentation()");
        assert.doesNotMatch(hide, /\b(?:clearPresentation|resetStream)\(/);
    });

    it("registers the script-facing presentation endpoint after seeding the held facts source", () => {
        // The script-facing wire names and fresh-source integration are
        // unpinned by decisions/reference rows. presentationfacts_test.cpp
        // exercises authorization, snapshots, leasing and replacement on a
        // private bus, not this effect's registration and reconnect wiring.
        const registration = extractBody(effectImpl, "bool ActiveWindowBorderEffect::ensureGroupEndpointRegistered()");
        const registered = /\bensureDbusEndpointOn\(\s*m_groupBus,\s*QStringLiteral\("com\.omnitiler\.ActiveBorder"\),\s*QStringLiteral\("\/com\/omnitiler\/ActiveBorder"\)/.exec(registration);
        assert.ok(registered, "register the well-known name and object, not just unregister them");
        const busRegistration = extractBody(effectImpl, "bool ActiveWindowBorderEffect::ensureDbusEndpointOn(");
        assert.match(busRegistration, /\bbus\.registerService\(service\)/);
        assert.match(busRegistration, /\bbus\.registerObject\(path,\s*object,\s*QDBusConnection::ExportScriptableContents\)/);
        assert.match(effectImpl, /Q_CLASSINFO\("D-Bus Interface", "com\.omnitiler\.ActiveBorder1"\)/);
        assert.match(effectImpl, /\bQ_SCRIPTABLE void WaitPresentationFacts\(/);
        // The dedicated-bus reconnect lives in dedicatedbus.h:
        // registration fails closed on a dropped bus, and the seam
        // drops the stale named handle before reconnecting under the
        // dedicated name.
        assert.match(registration, /if \(!m_groupBus\.isConnected\(\)\) \{\s*return false;\s*\}/);
        assert.match(dedicatedBus, /QDBusConnection::disconnectFromBus\(busName\);[\s\S]*?bus = QDBusConnection::connectToBus\(QDBusConnection::SessionBus,\s*busName\);/);
        const beforeRegistration = registration.slice(0, registered.index);
        for (const seed of ["noteFactsStyle()", "noteFactsChord()", "m_stage.bindFacts("]) {
            assert.ok(beforeRegistration.includes(seed), `seed ${seed} before registration`);
        }
        const recovery = extractBody(effectImpl, "void ActiveWindowBorderEffect::ensureEndpointsRegistered()");
        // The same per-endpoint recovery guards now live in the seam,
        // with this effect's bus, name and availability flags bound to
        // it; a reconnect clears both flags (see dedicatedbus.h).
        assert.match(recovery, /ensureDedicatedEndpoints\(\s*m_groupBus,\s*m_groupBusName,\s*m_groupDbusAvailable,\s*m_gestureDbusAvailable,/);
        assert.match(recovery, /ensureGroupEndpointRegistered\(\)[\s\S]*?ensureGestureEndpointRegistered\(\)/);
        assert.match(dedicatedBus, /!groupAvailable \|\| !bus\.isConnected\(\)/);
        assert.match(dedicatedBus, /!gestureAvailable \|\| !bus\.isConnected\(\)/);
        assert.match(dedicatedBus, /groupAvailable = false;[\s\S]*?gestureAvailable = false;/);
    });

    it("parents the border and underlay locally at their decided stack positions", () => {
        // docs/decisions/visuals.md#group-underlay-rendering-and-stacking:
        // the border belongs to the target; the filled underlay belongs to the
        // lowest painted member and translates the core rectangle, unscaled.
        assert.match(effectImpl, /m_borderItem\.setZ\(-1\)/);
        assert.match(effectImpl, /m_borderItem\.setParentItem\(m_trackedWindow->windowItem\(\)\)/);
        const anchor = extractBody(effectImpl, "void ActiveWindowBorderEffect::updateGroupAnchorAndGeometry()");
        assert.match(anchor, /for \(EffectWindow \*candidate : effects->stackingOrder\(\)\)[\s\S]*?candidateItem->isVisible\(\)[\s\S]*?underlayMembers\.contains\(bare\)[\s\S]*?anchor = candidate;\s*break;/);
        assert.match(anchor, /m_groupItem\.setParentItem\(anchorItem\);\s*m_groupItem\.setZ\(-2\)/);
        assert.match(anchor, /m_groupItem\.setParentItem\(nullptr\)/);
        assert.doesNotMatch(effectImpl, /m_groupItem\.setParentItem\([^;]*overlayItem\(/);
        assert.match(effectImpl, /m_groupItem\.setImage\(/);
        assert.match(anchor, /m_router\.paint\.underlayOuter[\s\S]*anchorItem->mapFromScene\(outerRect\)/);
        assert.match(anchor, /\bconnect\(anchor, &EffectWindow::windowFrameGeometryChanged/);
        assert.match(effectImpl, /\bconnect\(effects, &EffectsHandler::stackingOrderChanged/);
    });

    it("replays the accepted border descriptor against live window geometry", () => {
        // docs/decisions/contract.md#anchored-border-r20: live frame, held
        // outsets/width/radius, no absolute border geometry from the wire.
        const border = extractBody(effectImpl, "void ActiveWindowBorderEffect::updateBorder()");
        assert.match(border, /borderGeometryFromLiveFrame\(host\.trackedFrame,\s*m_router\.paint\.borderOutsetLeft,[\s\S]*?m_router\.paint\.borderWidth,/);
        assert.match(border, /ringOutlineForWidth\([^;]*m_router\.paint\.borderWidth[^;]*m_router\.paint\.borderRadius, borderThemeAccent\(\)\)/);
        assert.match(border, /itemInnerRect = window \? window->windowItem\(\)->mapFromScene\(innerRect\) : RectF\(\)/);
        assert.match(border, /presentationApplyBorderRing\(m_borderItem, visible, itemInnerRect,/);
    });

    it("routes native focus, frame and structural invalidations into presentation", () => {
        // docs/decisions/world-rendering.md#kde-renderer-freshness:
        // native publications must refresh/hide without waiting for new paint.
        // KWin v6.8.1 src/effect/effectwindow.h:746,767,806,823.
        for (const [signal, slot, stage] of [
            ["windowFrameGeometryChanged", "onTrackedFrameChanged", "onTrackedFrame"],
            ["windowFrameGeometryChanged", "onGroupMemberFrameChanged", "onMemberFrame"],
            ["minimizedChanged", "onGroupMemberVisibilityChanged", "onVisibilityChanged"],
            ["windowFullScreenChanged", "onTrackedFullscreenChanged", "onFullscreenChanged"],
            ["windowFullScreenChanged", "onGroupMemberFullscreenChanged", "onFullscreenChanged"],
            ["windowDesktopsChanged", "onGroupMemberDesktopsChanged", "onLayoutChanged"],
        ]) {
            assert.match(effectImpl, new RegExp(`\\bconnect\\(\\w+,\\s*&EffectWindow::${signal},\\s*this,\\s*&ActiveWindowBorderEffect::${slot}\\)`));
            const callback = extractBody(effectImpl, `void ActiveWindowBorderEffect::${slot}(`);
            assert.match(callback, new RegExp(`\\bm_stage\\.${stage}\\([\\s\\S]*\\bapplyStageRefresh\\(`));
        }
        for (const signal of ["screenAdded", "screenRemoved", "desktopAdded", "desktopRemoved", "desktopChanged",
            "showingDesktopChanged", "virtualScreenGeometryChanged"]) {
            assert.match(effectImpl, new RegExp(`\\bconnect\\(effects,\\s*&EffectsHandler::${signal}\\b[^;]+onWorkspaceStructureChanged\\(`));
        }
        // docs/spec/reference-outcomes.md:6942: activation hides display
        // immediately without replacing the stream or discarding order.
        assert.match(effectImpl, /\bconnect\(effects,\s*&EffectsHandler::windowActivated[\s\S]*?\n\s*onWindowActivated\(\);\s*\}\);/);
        const activation = extractBody(effectImpl, "void ActiveWindowBorderEffect::onWindowActivated()");
        assert.match(activation, /\bm_stage\.onActivation\(\)[\s\S]*\bapplyStageRefresh\(/);
        assert.doesNotMatch(activation, /\b(?:clearPresentation|resetStream)\(/);
    });

    it("observes Meta+Shift passively and publishes the level as a fact", () => {
        // docs/decisions/visuals.md#group-underlay-style-and-trigger;
        // docs/decisions/engine.md#shared-presentation-and-cursor-authority.
        // KWin v6.8.1 src/effect/effecthandler.cpp:207–235 delivers
        // mouseChanged on input and modifier changes, without polling.
        assert.match(effectImpl, /\bconnect\(effects,\s*&EffectsHandler::mouseChanged/);
        const chord = extractBody(effectImpl, "void ActiveWindowBorderEffect::onMouseChanged(");
        assert.match(chord, /\bpresentationObserveChord\(m_firstMouseSeen, m_chordHeld, modifiers\)/);
        assert.match(chord, /\bnoteFactsChord\(\)/);
        // Unchanged motion returns before Stage 5 evaluation and item work.
        const earlyReturn = chord.indexOf("if (!observation.changed)");
        const refresh = chord.indexOf("updateGroupVisibility()");
        assert.ok(earlyReturn >= 0 && refresh > earlyReturn, "return before Stage 5 evaluation");
    });

    it("refreshes the cached accent on the Plasma Colors KCM palette broadcast", () => {
        assert.match(effectImpl, /QStringLiteral\("\/KGlobalSettings"\),\s*QStringLiteral\("org\.kde\.KGlobalSettings"\), QStringLiteral\("notifyChange"\)/);
        const change = extractBody(effectImpl, "void ActiveWindowBorderEffect::onGlobalSettingsChanged(");
        assert.match(change, /\bm_accentCache\.onGlobalSettingsChanged\(type\)/);
        const accent = extractBody(effectImpl, "QColor ActiveWindowBorderEffect::borderThemeAccent(");
        assert.match(accent, /m_accentCache\.resolve\(\[\][\s\S]*?colorConfig->reparseConfiguration\(\)/);
        assert.doesNotMatch(extractBody(effectImpl, "void ActiveWindowBorderEffect::reconfigure("), /m_accentCache/);
    });

    it("uses the live producing gesture for the core preview and invalidates it at gesture boundaries", () => {
        // docs/decisions/world-rendering.md#active-drag-preview-continuity
        // and reference-outcomes.md:6936,6941: use live producer identity,
        // not neighbor identity, and keep same-gesture motion continuity.
        const host = extractBody(effectImpl, "Stage5HostView ActiveWindowBorderEffect::currentHostView(");
        assert.match(host, /host\.liveGestureInstance\s*=\s*m_gestureSource->instance\(\)/);
        assert.match(host, /host\.liveGestureSerial\s*=\s*m_gestureSource->openSerial\(\)/);
        // KWin v6.8.1 src/window.h:1346 supplies the move-only native flag.
        const motion = extractBody(effectImpl, "bool ActiveWindowBorderEffect::isGenuineMoverFrame(");
        assert.match(motion, /inner->isInteractiveMove\(\)/);
        assert.match(effectImpl, /m_dragPreviewItem\.setParentItem\(effects->scene\(\)->overlayItem\(\)\)/);
        const preview = extractBody(effectImpl, "void ActiveWindowBorderEffect::updateDragPreview()");
        assert.match(preview, /m_stage\.decide\(currentHostView\(\)\)\.preview[\s\S]*m_router\.paint\.previewRect/);
        for (const marker of ["onGestureDragStart(", "onGestureDragFinish(", "forgetGestureWindow("]) {
            const route = extractBody(effectImpl, `void ActiveWindowBorderEffect::${marker}`);
            assert.match(route, /\bapplyStageRefresh\(m_stage\.onGestureBoundary\(/);
        }
    });

    it("does not source raw native IDs or payloads for presentation diagnostics", () => {
        // docs/decisions/observability.md#cross-component-diagnostics.
        for (const marker of ["emitPresentationSetterDiag(", "emitPresentationTransitionDiag("]) {
            const emitter = extractBody(effectImpl, `void ActiveWindowBorderEffect::${marker}`);
            assert.doesNotMatch(emitter, /\b(?:internalId|payloadBytes|activeBytes)\b/);
        }
    });

    it("seeds the maximize hide veto from committed state and observes native transitions", () => {
        // docs/decisions/kde.md#kde-fullscreen-presentation-and-host-integration;
        // KWin v6.8.1 src/window.h:1271 and src/effect/effectwindow.h:723,739.
        const seed = extractBody(effectImpl, "void ActiveWindowBorderEffect::subscribeMaximize(");
        assert.match(seed, /inner->maximizeMode\(\)\s*!=\s*0/);
        for (const signal of ["windowMaximizedStateAboutToChange", "windowMaximizedStateChanged"]) {
            assert.match(seed, new RegExp(`\\bconnect\\(window,\\s*&EffectWindow::${signal}\\b`));
        }
    });

    it("binds the accepted foreground to the live window identity and fails closed on endpoint loss", () => {
        // docs/decisions/contract.md#anchored-border-r20; docs/decisions/kde.md
        // #native-effect-packaging-and-version-pin. KWin v6.8.1
        // src/window.h:1116–1122 exposes the window lifetime ID.
        const foreground = extractBody(effectImpl, "bool ActiveWindowBorderEffect::foregroundMatchesNow()");
        assert.match(foreground, /effects->activeWindow\(\)[\s\S]*?->internalId\(\)\.toString\(QUuid::WithoutBraces\)/);
        assert.match(foreground, /==\s*m_router\.paint\.foreground/);
        const setter = extractBody(effectImpl, "void ActiveWindowBorderEffect::applyPresentation(");
        assert.match(setter, /if\s*\(\s*!m_groupDbusAvailable\s*\)\s*\{\s*?(?:\/\/[^\n]*\n\s*)*hidePresentation\(/);
    });

    it("uses passive input and event-driven painting", () => {
        // docs/decisions/visuals.md#group-underlay-style-and-trigger and
        // #group-underlay-rendering-and-stacking: no polling, timed paint,
        // input takeover, or custom scene renderer. KWin v6.8.1
        // src/effect/effecthandler.h:178–208 describes the paint and grab APIs.
        // The passive Esc delivery fence is not an input grab:
        // docs/spec/reference-outcomes.md#kde-cross-output-drag-native-scope-discriminator.
        const forbidden = /\b(?:startMousePolling|grabKeyboard|startMouseInterception|(?:pre|post)PaintScreen|prePaintWindow|paintWindow|drawWindow|startTimer|singleShot)\s*\(|\bQTimer\s*[*&\w]|\bnew\s+QTimer\b/;
        assert.doesNotMatch(effectImpl, forbidden);
        assert.doesNotMatch(effectHeader, forbidden);
    });

    it("leaves the paintScreen passthrough to the Effect base class", () => {
        // The effect draws through scene items, so it has no paintScreen
        // override: the base class already forwards to effects->paintScreen
        // on both the void (6.7) and bool (6.8+) signatures, and no
        // compile-version gate is needed.
        assert.doesNotMatch(effectHeader, /\bpaintScreen\s*\(/);
        assert.doesNotMatch(effectImpl, /\bpaintScreen\s*\(/);
        assert.doesNotMatch(cmake, /OMNITILER_KWIN_PAINTSCREEN_BOOL|KWin_VERSION VERSION_GREATER_EQUAL "6\.8"/);
    });

    it("declines paint-chain participation and direct-scanout blocking", () => {
        // KWin v6.8.1 src/effect/effect.cpp:401,535 defaults both to true.
        // src/effect/effecthandler.cpp:424-435 builds the paint chain from
        // isActive() and :1322-1326 scans blocksDirectScanout() over exactly
        // that chain; src/scene/workspacescene.cpp:415 falls back to full
        // compositing for any blocker. Scene items paint through the scene
        // graph, not these callbacks, so the effect opts out of both.
        assert.match(effectHeader, /\bbool isActive\(\) const override;/);
        assert.match(effectHeader, /\bbool blocksDirectScanout\(\) const override;/);
        assert.match(extractBody(effectImpl, "bool ActiveWindowBorderEffect::isActive() const"), /return false;/);
        assert.match(extractBody(effectImpl, "bool ActiveWindowBorderEffect::blocksDirectScanout() const"), /return false;/);
    });

    it("hooks native start, step and finish to the one effect-owned gesture lifecycle", () => {
        // docs/decisions/engine.md#gesture-lifecycle-and-native-transport;
        // KWin v6.8.1 src/effect/effectwindow.h:674–710 declares the three
        // signals; src/window.h:816 exposes native move/resize geometry.
        // The exact script-facing service/path names are unpinned.
        const registration = extractBody(effectImpl, "bool ActiveWindowBorderEffect::ensureGestureEndpointRegistered()");
        assert.match(registration, /\bensureDbusEndpointOn\(\s*m_groupBus,\s*QStringLiteral\("com\.omnitiler\.Gesture"\),\s*QStringLiteral\("\/com\/omnitiler\/Gesture"\),\s*m_gestureSource\b/);
        const hookup = extractBody(effectImpl, "void ActiveWindowBorderEffect::attachGestureWindow(");
        for (const signal of ["windowStartUserMovedResized", "windowStepUserMovedResized", "windowFinishUserMovedResized"]) {
            assert.match(hookup, new RegExp(`\\bconnect\\(window,\\s*&EffectWindow::${signal}\\b`));
        }
        assert.match(effectImpl, /->moveResizeGeometry\(\)/);
    });
});
describe("active-border visibility diagnostics", () => {
    // docs/decisions/observability.md#cross-component-diagnostics:
    // native window IDs and raw payloads are redacted; normal diagnostics
    // must not add frame or pointer-step noise.
    it("does not source raw native IDs or payloads for active-border diagnostics", () => {
        for (const marker of [
            "void ActiveWindowBorderEffect::subscribeMaximize(",
            "void ActiveWindowBorderEffect::emitActiveBorderEndpoint(",
            "void ActiveWindowBorderEffect::emitActiveBorderVisible(",
        ]) {
            assert.doesNotMatch(extractBody(effectImpl, marker), /\b(?:internalId|payloadBytes|activeBytes)\b/);
        }
    });

    it("does not log active-border diagnostics from pointer callbacks", () => {
        const pointer = extractBody(effectImpl, "void ActiveWindowBorderEffect::onMouseChanged(");
        assert.doesNotMatch(pointer, /\b(?:logActiveBorderDiag|emitActiveBorder\w*|qCInfo)\b|omnitiler:active-border:/);
    });
});
