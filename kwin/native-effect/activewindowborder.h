// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2026 Michael Alexander
#pragma once

#include "activeborderlogic.h"
#include "presentation_consumer.h"
#include "presentation_router.h"
#include "presentation_stage5.h"

#include <effect/effect.h>
#include <effect/effectwindow.h>
#include <scene/imageitem.h>
#include <scene/outlinedborderitem.h>

#include <QDBusConnection>
#include <QHash>
#include <QMetaObject>
#include <QPointF>
#include <QPointer>
#include <QRect>
#include <QRectF>
#include <QSet>
#include <QString>

#include <memory>


namespace KWin
{

class GestureEscFence;
class GestureFactsSource;
class LogicalOutput;

class ActiveWindowBorderEffect : public Effect
{
    Q_OBJECT

public:
    ActiveWindowBorderEffect();
    ~ActiveWindowBorderEffect() override;

    // Scene items render through the scene graph, not the effect paint
    // chain. KWin includes only isActive() effects in that chain and scans
    // blocksDirectScanout() over exactly those effects (v6.8.1
    // src/effect/effecthandler.cpp:424-435,1322-1326); both base defaults
    // are true, which would add a forwarding chain step and force full
    // compositing (src/scene/workspacescene.cpp:415). Decline both.
    bool isActive() const override;
    bool blocksDirectScanout() const override;

    // Read-only presentation paint (Stage 5, pure renderer): replaces the
    // held paint with accepted core shapes only (border, underlay, drop
    // preview) plus the serving generation/revision for order fencing and
    // the causal coverage witness. Malformed payloads hide the display;
    // same-generation older revisions and older same-instance coverage
    // never resurrect it. Never derives geometry, eligibility, or policy.
    void applyPresentation(const QString &payload);
    void clearPresentation();
    // Display-only presentation hide (Stage 5): clears the visible paint
    // while retaining order/invalidation evidence. Serves the subscriber's
    // error/watchdog path; stream replacement still uses the resetting
    // clear above.
    void hidePresentation();
    QString presentationStatus() const;
    // Versioned raw presentation facts for the script route (Stage 3
    // ingress, read-only): pushes the observed chord level and the actual
    // style configuration into the held facts source on the well-known
    // object. The source bumps its revision only on material change.
    void noteFactsChord();
    void noteFactsStyle();
    // Stage 5 causal invalidation: the effect-owned monotonic witness
    // advances on geometry, activation/focus, and gesture boundaries. Each
    // bump publishes into the facts snapshot (so the script carries the
    // new covered value) and advances the renderer's latest witness.
    void noteFactsInvalidation();
    QString factsInstance() const;

private:
    friend class GestureEscFence;
    void reconfigure(ReconfigureFlags flags) override;
    Q_SLOT void onGlobalSettingsChanged(int type, int detail);
    QColor borderThemeAccent();
    // Production activation route (Stage 5): display-only hide plus the
    // causal bump, then tracked-window and visibility refresh. The
    // windowActivated signal delegates here directly; the offline gate
    // pins this exact body.
    void onWindowActivated();
    void setTrackedWindow(EffectWindow *window);
    // Tracked-output retarget: the border anchor follows the tracked
    // window across outputs. The inner Window output change retargets the
    // LogicalOutput scale/geometry subscriptions; any output or scale
    // change is structural (union scope plus tick, chain clear) through
    // the existing layout route. Precise disconnects on retarget and
    // teardown.
    void retargetTrackedOutput();
    void onTrackedOutputChanged();
    void subscribeMaximize(EffectWindow *window);
    void unsubscribeMaximize(EffectWindow *window);
    // Group member visibility observation: every window subscribes its
    // existing public minimizedChanged/windowHiddenChanged signals once;
    // the handler re-anchors only for presentation-held member ids, so
    // minimizing/restoring a lower member preserves the underlay without
    // timers or polling. Precise disconnects never touch the tracked-window
    // signals sharing minimizedChanged.
    void subscribeGroupVisibility(EffectWindow *window);
    void unsubscribeGroupVisibility(EffectWindow *window);
    void onGroupMemberVisibilityChanged(EffectWindow *window);
    // Authoritative gesture lifecycle observation (decision B): one
    // effect-owned lifecycle mints immutable {instance, serial} identity,
    // freezes start facts at Started, owns the phase, and resolves Esc
    // only through the causal delivery fence. The gesture endpoint
    // reports the terminal, never geometry inference: the retired oracle
    // verdict route is gone, and the core GestureIngress lane alone owns
    // preview/drop/resize/hover.
    void attachGestureWindow(EffectWindow *window);
    void forgetGestureWindow(EffectWindow *window);
    void onGestureDragStart(EffectWindow *window);
    void onGestureDragStep(EffectWindow *window);
    void onGestureDragFinish(EffectWindow *window);
    // Delivery-fence arm (passive only): called by the fence filter when an
    // Esc reaches InteractiveMoveResize. Arms only when the exact currently
    // active native move/resize window matches the tracked open native
    // identity in an interactive mode; records nothing by itself, and the
    // next finish consumes the arm synchronously.
    void noteGestureEsc();
    // Captures the exact interactive-move window at Started; the preview
    // stays gated on this live liveness plus the accepted paint each
    // refresh. The preview's published `win` is the insertion neighbor,
    // never the mover: no identity match against the mover is performed
    // here.
    void updateGroupMoveArm(EffectWindow *window);
    // Live interactive-move liveness for the drop preview: a non-deleted
    // tracked move window exists. No identity or policy decision.
    bool groupMoveLiveNow() const;
    void updateMaximizedState(EffectWindow *window, bool maximized, bool committed);
    // Native geometry-freshness vetoes (findings F/G): the tracked frame
    // changing dirties the border paint, and any held member frame changing
    // dirties the underlay paint (the underlay depends on ALL members, not
    // just the anchor). Both stay hidden until a strictly newer accepted
    // paint arrives; no live-frame comparison, so same-window moves and
    // A->B->A races never resurrect stale shapes without a fresh paint.
    // Fullscreen-mode transitions (enter or exit) bump the same witness
    // across all scopes: pre-transition shapes must not linger in either
    // direction (finding: native race).
    void onTrackedFrameChanged();
    void onTrackedFullscreenChanged();
    void onGroupMemberFrameChanged(EffectWindow *window);
    // Non-tracked structural member routes (exact window identity, never
    // timing or geometry): an untracked window's fullscreen transition or
    // desktop-membership change advances the witness exactly once (the
    // tracked window's own handlers already covered it, so the member
    // fullscreen route skips the tracked window on the same emission).
    void onGroupMemberFullscreenChanged(EffectWindow *window);
    void onGroupMemberDesktopsChanged(EffectWindow *window);
    // Workspace-structure route for output/desktop/show-desktop/geometry
    // changes with no per-window signal: union scope plus the structural
    // tick, then a full refresh.
    void onWorkspaceStructureChanged(bool rosterOnly = false);
    // Genuine mover-motion identity (exact, never timing, geometry, cursor
    // position, or pointer matching): the changed window names the live
    // open gesture window and its inner window holds an interactive move.
    // A resize drag, scripted move, post-finish stray, or unreadable live
    // state is structural, never motion.
    bool isGenuineMoverFrame(EffectWindow *window) const;
    // Pure-renderer paint: each shape renders the held accepted core rects
    // verbatim (KWin logical units; item anchoring translates spaces without
    // a second outset or scaling) gated on the live foreground match, the
    // geometry-freshness floors, plus immediate hide-only vetoes
    // (deleted/minimized/fullscreen/hidden/maximized/applet/endpoint). The
    // border ring replays the published outer exactly: its stroke is derived
    // strictly from the published inner/outer pair (half the uniform inset),
    // never from live config width. No eligibility, reason, or geometry
    // derivation. Visibility gates are decided by the extracted Stage 5
    // handler from one injected host view; these methods only apply them
    // to the live items.
    void updateBorder();
    void updateOutline();
    void updateDragPreview();
    void updateDragPreviewFill();
    void updateGroupUnderlayFill();
    // Lowest-stacked renderable presentation member anchor: picks the first
    // stacking-order window whose bare-UUID internalId matches the held
    // paint member list and whose EffectWindow isVisible() plus WindowItem
    // effective visibility hold (skips minimized/hidden/off-current members
    // whose item would hide the underlay), reparents the filled underlay
    // there, and remaps the stored core outer rect into the anchor item
    // coordinates. The stored outer rect is consumed verbatim: the
    // gap/width/extension expansion already happened core-side. Tracks the
    // current anchor's windowFrameGeometryChanged to remap on frame moves
    // without a fresh payload; disconnects the old anchor on change/clear.
    // Member minimizedChanged/windowHiddenChanged re-anchor via
    // onGroupMemberVisibilityChanged. No logging of ids.
    void updateGroupAnchorAndGeometry();
    // Existing live observation: the committed maximizeMode() seed plus the
    // native transition signals stay authoritative for the hide veto only;
    // they never derive visibility.
    bool nativeMaximizedNow(EffectWindow *window) const;
    void updateGroupVisibility();
    void onMouseChanged(const QPointF &pos, const QPointF &oldPos, Qt::MouseButtons buttons, Qt::MouseButtons oldButtons,
        Qt::KeyboardModifiers modifiers, Qt::KeyboardModifiers oldModifiers);
    // Live hide-only veto shared by every shape: a live active window that
    // is not deleted/minimized/fullscreen/hidden/maximized/applet. Core
    // visibility plus the foreground match decide; this only vetoes.
    bool isLiveEligibleNow() const;
    // One injected host view for the extracted Stage 5 visibility
    // decision: endpoint, foreground match, liveness, anchor, move, and
    // the live open gesture identity, all read live here.
    Stage5HostView currentHostView(bool readWorkspace = false);
    // Applies one extracted refresh set: remaps the anchor, re-evaluates
    // the gated surfaces, and repaints only. Final item states commute,
    // so the fixed order below carries no policy.
    void applyStageRefresh(const Stage5Refresh &refresh);
    // Live foreground match against the held paint: the active window's
    // bare-UUID identity equals the published foreground token (non-empty).
    // Stale paints never render under a new focus.
    bool foregroundMatchesNow() const;

    const bool m_isOpenGL;
    // Live KDE accent, refreshed only after Plasma's palette notification.
    PresentationAccentCache m_accentCache;
    OutlinedBorderItem m_borderItem;
    // Filled-translucent group underlay below every group member (ImageItem
    // with a 1x1 solid configured-color image scaled to the outer rect).
    // Value member for auto-lifetime; visual parent is the lowest-stacked
    // renderable member WindowItem at Z=-2 so it slides with the workspace and higher
    // members occlude it normally. Detached (null parent) with no valid
    // anchor so it can never draw as a screen overlay; stays hidden there.
    ImageItem m_groupItem;
    // Held accepted presentation plus the single-owner causal routing:
    // the complete core shapes with the serving generation/revision for
    // order fencing, the production router for every paint-state
    // transition (frames, activation, gesture boundaries, endpoint
    // paints, hides, resets), and the effect-owned monotonic witness the
    // facts snapshot publishes. The member id list feeds the
    // lowest-stacked anchor choice only; geometry is consumed verbatim.
    // Never logged. Signal handlers delegate to the extracted KWin-free
    // Stage 5 handler below (same ownership, no second policy owner, no
    // new ordering authority).
    PresentationRouter m_router;
    // Extracted Stage 5 invalidation/coverage/surface-visibility
    // orchestration over m_router (Qt-only, no KWin headers): counter
    // advances, facts publication, accepted-presentation coverage, and
    // every surface's refresh/visibility decision. KWin handlers stay
    // thin adapters supplying live reads and painting.
    PresentationStage5 m_stage;
    QPointer<EffectWindow> m_groupAnchor;
    // Exact interactive-move window captured at Started (latest gesture
    // wins). The preview needs this liveness plus the held paint, so a
    // stale preview alone never shows. Cleared on Finish/cancel or removal
    // of that exact window. Never compared against the published
    // insertion-neighbor identity.
    QPointer<EffectWindow> m_groupMoveWindow;
    // Filled-translucent preview above windows (ImageItem with a 1x1 solid
    // configured-color image scaled to the stored rect). Value member for
    // auto-lifetime with the effect; visual parent is the scene overlay.
    ImageItem m_dragPreviewItem;
    QRect m_dragPreviewRect;
    bool m_dragPreviewVisible = false;
    QPointer<EffectWindow> m_trackedWindow;
    // Live tracked output plus its exact signal subscriptions: retargeted
    // on tracked-window switches and inner-Window output changes,
    // disconnected on teardown. The output (not the config) owns the live
    // scale the border anchor proves against.
    QPointer<LogicalOutput> m_trackedOutput;
    QMetaObject::Connection m_trackedOutputConnection;
    QMetaObject::Connection m_trackedScaleConnection;
    QMetaObject::Connection m_trackedGeometryConnection;
    // Non-owning window observers: the sets are pruned on windowDeleted and
    // windowClosed (plus exact per-window disconnects in forgetGestureWindow),
    // so they never outlive a window. The QPointer members above cover observers
    // whose native object may disappear without a matching unsubscribe call.
    QSet<EffectWindow *> m_maximizedWindows;
    QSet<EffectWindow *> m_maximizeSubscribed;
    QSet<EffectWindow *> m_groupVisibilitySubscribed;
    // Sole owner of the well-known ActiveBorder object (GroupHighlightObject,
    // defined in the implementation, which owns its PresentationFactsSource).
    // No QObject parent: destruction order is the explicit teardown below so
    // the object is unregistered and destroyed before the dedicated
    // connection shuts down. m_stage keeps a non-owning facts observer and is
    // unbound before this owner is reset.
    std::unique_ptr<QObject> m_groupDbusObject;
    // Effect-owned dedicated connection to the same session bus for the
    // ActiveBorder endpoint. Qt forbids delayed replies on local-loop
    // (same-connection) messages, so the held WaitPresentationFacts waiter
    // cannot complete when the endpoint and the script caller share
    // QDBusConnection::sessionBus. The dedicated connection reaches the
    // same bus (same service/path/interface/shape; the script still calls
    // via KWin's sessionBus), so held replies route cross-connection.
    // Exact owned teardown only: unregister the object/service on this
    // connection, then disconnectFromBus(name); never touches the shared
    // sessionBus registrations.
    QString m_groupBusName;
    QDBusConnection m_groupBus;
    // Authoritative gesture lifecycle (decision B): the effect-owned
    // D-Bus source plus the passive Esc fence. The source registers on the
    // effect-owned dedicated connection (same bus as the ActiveBorder
    // endpoint), so held WaitGesture replies route cross-connection. The
    // fence installs at InteractiveMoveResize weight after the builtin
    // consumer exists, so lower_bound ordering places it immediately before
    // the builtin: it observes Esc after earlier consumers and never
    // consumes. Both tear down with the effect exactly.
    QSet<EffectWindow *> m_gestureAttached;
    QHash<EffectWindow *, QString> m_gestureWinIds;
    // Sole owner of the gesture D-Bus source, independently of the group
    // object so one endpoint's failure never tears down the other. No QObject
    // parent: reset at the explicit teardown/rebind points so a held waiter
    // completes before the dedicated connection shuts down.
    std::unique_ptr<GestureFactsSource> m_gestureSource;
    // Sole owner of the passive input filter. InputEventFilter's destructor
    // uninstalls it from the live input redirection; reset first in teardown so
    // no live dispatch can arm the dying source.
    std::unique_ptr<GestureEscFence> m_gestureFence;
    bool m_gestureDbusAvailable = false;
    bool m_gestureEndpointFailedLogged = false;
    bool ensureGestureEndpointRegistered();
    void ensureGestureFence();
    void emitGestureDiag(const char *outcome, const char *phase);
    void emitGestureEndpoint();
    void logActiveBorderDiag(const QString &message);
    void emitActiveBorderEndpoint();
    // Bounded presentation observability only: setter receipt plus a
    // combined anchor/visibility transition. Fixed tokens and bits, no
    // identities, payload, geometry, or revision numbers. Failures never
    // gate painting.
    void emitPresentationSetterDiag(const char *outcome);
    void emitPresentationTransitionDiag();
    void syncPresentationTransitionDiag();
    // Shared idempotent D-Bus registration: only reports success when both
    // the well-known service name and the object path register; on partial
    // success rolls back only what this attempt acquired. Never unregisters
    // an endpoint owned elsewhere. No timers or polling.
    bool ensureDbusEndpoint(const QString &service, const QString &path, QObject *object, bool *serviceOkOut, bool *objectOkOut);
    bool ensureDbusEndpointOn(QDBusConnection &bus, const QString &service, const QString &path, QObject *object,
        bool *serviceOkOut, bool *objectOkOut);
    // ActiveBorder endpoint on the effect-owned dedicated connection (same
    // bus, same service/path/interface/shape). Establishes the connection
    // once, binds the group object (and its facts source) to exactly that
    // connection, and registers there. Fail/recover on the existing
    // activation/reconfigure events; no retry polling.
    bool ensureGroupEndpointRegistered();
    void ensureEndpointsRegistered();
    void emitActiveBorderVisible(bool visible, const char *reason, bool appletPopup);
    bool m_groupVisible = false;
    bool m_chordHeld = false;
    bool m_firstMouseSeen = false;
    bool m_groupDbusAvailable = false;
    // Once-each redacted transition state: first partial/unavailable log per
    // endpoint and press spy, plus a single recovery log on each recovery.
    // No repeated registration while healthy, no repeated logging while ill.
    bool m_groupEndpointFailedLogged = false;
    // Bounded visibility diagnostic edge state (two scalars, no ledger):
    // whether the first updateBorder() evaluation was emitted, and the last
    // emitted visibility. updateBorder() emits exactly on first evaluation
    // and then only when computed visibility flips.
    bool m_borderDiagEmitted = false;
    bool m_borderDiagVisible = false;
    // Current anchor outcome for diagnostics plus the last emitted
    // transition (anchor reason + visibility). Setter syncs without
    // emitting; non-setter paths emit only on material change.
    const char *m_presentationAnchorDiag = "no-presentation";
    const char *m_presentationTransDiagAnchor = "no-presentation";
    bool m_presentationTransDiagVisible = false;
    bool m_presentationTransDiagEmitted = true;
};

} // namespace KWin
