// SPDX-License-Identifier: GPL-2.0-or-later
// SPDX-FileCopyrightText: 2026 Michael Alexander
#include "activewindowborder.h"
#include "activeborderconfig.h"
#include "activeborderlogic.h"
#include "gesture_lifecycle.h"
#include "gesturefacts.h"
#include "presentationfacts.h"

#include <KColorScheme>
#include <KSharedConfig>

#include <core/inputdevice.h>
#include <core/output.h>
#include <effect/effecthandler.h>
#include <input.h>
#include <input_event.h>
#include <input_event_spy.h>
#include <options.h>
#include <scene/workspacescene.h>
#include <scene/windowitem.h>
#include <virtualdesktops.h>
#include <window.h>
#include <workspace.h>

#include <QByteArray>
#include <QColor>
#include <QDBusConnection>
#include <QDBusContext>
#include <QDBusError>
#include <QDBusMessage>
#include <QImage>
#include <QLoggingCategory>
#include <QPalette>
#include <QTimer>
#include <QUuid>

#include <climits>
#include <cmath>
#include <cstddef>

namespace KWin
{

Q_LOGGING_CATEGORY(lcActiveBorder, "omnitiler.activeborder");

namespace
{

class GroupHighlightObject : public QObject, protected QDBusContext
{
    Q_OBJECT
    Q_CLASSINFO("D-Bus Interface", "com.omnitiler.ActiveBorder1")

public:
    explicit GroupHighlightObject(ActiveWindowBorderEffect *effect, const QDBusConnection &connection,
        QObject *parent = nullptr)
        : QObject(parent)
        , m_effect(effect)
        , m_bus(connection)
        , m_facts(new PresentationFactsSource(connection, this))
    {
    }

    PresentationFactsSource *facts() const
    {
        return m_facts;
    }

public Q_SLOTS:
    // Read-only presentation paint (Stage 5, pure renderer): one strict
    // JSON payload with accepted core shapes (see presentation_consumer.h).
    // Malformed payloads clear; same-generation older revisions never
    // resurrect. Never derives geometry, eligibility, or policy.
    Q_SCRIPTABLE void SetPresentation(const QString &payload)
    {
        if (m_effect) {
            m_effect->applyPresentation(payload);
        }
    }
    Q_SCRIPTABLE void ClearPresentation()
    {
        if (m_effect) {
            m_effect->clearPresentation();
        }
    }
    Q_SCRIPTABLE void HidePresentation()
    {
        if (m_effect) {
            m_effect->hidePresentation();
        }
    }
    // Versioned raw presentation facts for the KWin script route (Stage 3
    // ingress, read-only, no policy). The request carries the
    // script-known identity as JSON
    // ({"instance":"...","rev":"...","leaseMs":20000}); a mismatched
    // identity completes immediately with the fresh snapshot, otherwise
    // the call holds until a fact changes or the bounded lease expires.
    // Delayed reply: the effect owns the pending message, never the bus.
    Q_SCRIPTABLE void WaitPresentationFacts(const QString &request, const QDBusMessage &message)
    {
        if (!calledFromDBus()) {
            return;
        }
        setDelayedReply(true);
        if (m_effect) {
            m_facts->handleWait(request, message);
            return;
        }
        m_bus.send(message.createErrorReply(QDBusError::InvalidArgs,
            QStringLiteral("presentation facts unavailable")));
    }

private:
    ActiveWindowBorderEffect *m_effect = nullptr;
    // Exact connection the ActiveBorder object is registered on (the
    // effect-owned dedicated connection): error replies route here, never
    // the shared sessionBus.
    QDBusConnection m_bus;
    // Versioned raw presentation facts for the script route (Stage 3
    // ingress, read-only): the same production class the offline transport
    // test drives, held on this well-known object.
    PresentationFactsSource *m_facts = nullptr;
};

} // namespace

// Passive Esc delivery fence at InteractiveMoveResize weight (decision B).
// Installed after the builtin MoveResizeFilter exists, so the lower_bound
// install order (src/input.cpp, primary pin v6.7.4) places this fence
// immediately BEFORE the builtin consumer while staying AFTER earlier
// consumers (shortcuts at GlobalShortcut, effects at Effects): an Esc
// reaching this fence reaches the builtin in the same dispatch unless an
// earlier filter consumed it. No input spy arms anything: spies run before
// filters (src/keyboard_input.cpp, v6.7.4) and only observe, so there is no
// sticky prefilter arm; the fence below is the only arm site, and the
// effect verifies the exact native move/resize window before arming (see
// noteGestureEsc). Passive observer only: never consumes (always returns
// false), never calls finish, never patches KWin, no timers. It only
// records the arm, which the finish handler consumes synchronously.
//
// Source pins (primary: KWin v6.7.4; the installed host 6.8.0 headers carry
// the identical contract in input.h/input_event.h): processFilters is a
// synchronous ordered loop stopping at the first true; InputFilterOrder has
// Effects immediately before InteractiveMoveResize; installInputEventFilter
// inserts later same-weight filters before earlier ones; KeyboardKeyEvent
// carries a Qt::Key; the builtin MoveResizeFilter forwards to
// Window::keyPressEvent (Escape ends with finish(true), which emits
// interactiveMoveResizeFinished synchronously, re-emitted directly by
// src/effect/effectwindow.cpp) and consumes whenever a move/resize window
// exists.
class GestureEscFence : public InputEventFilter
{
public:
    explicit GestureEscFence(ActiveWindowBorderEffect *effect)
        : InputEventFilter(InputFilterOrder::InteractiveMoveResize)
        , m_effect(effect)
    {
    }

    bool keyboardKey(KeyboardKeyEvent *event) override
    {
        if (event != nullptr && m_effect != nullptr
            && gestureEscArmsFilter(event->key,
                   event->state == KeyboardKeyState::Pressed || event->state == KeyboardKeyState::Repeated)) {
            m_effect->noteGestureEsc();
        }
        // Never consume: the Esc must reach the builtin MoveResizeFilter in
        // this same dispatch for the arm to be causal.
        return false;
    }

private:
    ActiveWindowBorderEffect *m_effect = nullptr;
};

namespace
{

QRect quantizedGestureRect(const RectF &geometry)
{
    return QRect(static_cast<int>(std::lround(geometry.x())), static_cast<int>(std::lround(geometry.y())),
        static_cast<int>(std::lround(geometry.width())), static_cast<int>(std::lround(geometry.height())));
}

// Native start-geometry mechanics for the authoritative gesture lifecycle
// (read-only): the live move/resize frame at Started, quantized. Policy
// (move-vs-resize, targets, commits) lives in core; this only observes.
QRect gestureMoveResizeRect(EffectWindow *window)
{
    if (window == nullptr) {
        return QRect();
    }
    if (Window *inner = window->window()) {
        return quantizedGestureRect(inner->moveResizeGeometry());
    }
    return QRect();
}

// Live pointer proof for the authoritative gesture lifecycle (read-only):
// the global pointer quantized like the start rect, or absent when the
// input redirection is unavailable or the position is not finite. Never a
// fallback, never a gesture decision: absence rides as null cursor.
struct GesturePointer {
    bool has = false;
    QPoint point;
};

GesturePointer gesturePointerNow()
{
    InputRedirection *redir = input();
    if (redir == nullptr) {
        return GesturePointer{};
    }
    const QPointF pos = redir->globalPointer();
    if (!std::isfinite(pos.x()) || !std::isfinite(pos.y())) {
        return GesturePointer{};
    }
    const long x = std::lround(pos.x());
    const long y = std::lround(pos.y());
    if (x < INT_MIN || x > INT_MAX || y < INT_MIN || y > INT_MAX) {
        return GesturePointer{};
    }
    return GesturePointer{true, QPoint(static_cast<int>(x), static_cast<int>(y))};
}

// Native ring artwork for one exact width and radius (finding C): the
// color stays live host styling (the effect supplies the cached or
// overridden accent); the stroke and corner radius come from the held core
// descriptor (never live config width/radius, so capture-vs-live config
// drift cannot move the drawn outer edge). The theme/override predicate
// lives in activeborderlogic.h (shared test seam); the underlay and
// drop-preview fills below read their own config colors and never this
// predicate.
BorderOutline ringOutlineForWidth(double width, double radius, const QColor &themeColor)
{
    const QColor fallback = ActiveBorderConfig::borderColor();
    const bool useThemeColor = ActiveBorderConfig::useThemeColor();
    return BorderOutline(width, presentationBorderColor(themeColor, fallback, useThemeColor), BorderRadius(radius));
}

// Live tracked frame for the border anchor (read-only): the tracked
// window's frameGeometry quantized with TS Math.round semantics
// (floor(v + 0.5), halves toward +infinity), guarded finite and in int
// range. Unknown (never zeroed) on deleted windows, unreadable geometry,
// or non-finite/out-of-range values: the border hides until a proven
// frame arrives. Never a fallback, never a substitute for the chain.
struct LiveTrackedFrame {
    bool known = false;
    QRect frame;
};

// Live tracked output for the border anchor (read-only): the tracked
// window's real current output, read fresh on every use (inner Window
// output authoritative, EffectWindow screen fallback). Annotated unknown
// (never the cached subscription pointer, never a fallback guess) when
// unreadable: the border hides until a proven output arrives. The cached
// m_trackedOutput pointer keeps serving only the scale/geometry
// subscriptions retargeted on outputChanged.
LogicalOutput *liveTrackedOutput(EffectWindow *window)
{
    if (window == nullptr || window->isDeleted()) {
        return nullptr;
    }
    LogicalOutput *output = nullptr;
    try {
        if (Window *inner = window->window()) {
            output = inner->output();
        }
    } catch (...) {
        output = nullptr;
    }
    if (output == nullptr) {
        try {
            output = window->screen();
        } catch (...) {
            output = nullptr;
        }
    }
    return output;
}

LiveTrackedFrame liveTrackedFrame(EffectWindow *window)
{
    if (window == nullptr || window->isDeleted()) {
        return LiveTrackedFrame{};
    }
    double x = 0.0;
    double y = 0.0;
    double w = 0.0;
    double h = 0.0;
    try {
        const auto geometry = window->frameGeometry();
        x = static_cast<double>(geometry.x());
        y = static_cast<double>(geometry.y());
        w = static_cast<double>(geometry.width());
        h = static_cast<double>(geometry.height());
    } catch (...) {
        return LiveTrackedFrame{};
    }
    if (!std::isfinite(x) || !std::isfinite(y) || !std::isfinite(w) || !std::isfinite(h)) {
        return LiveTrackedFrame{};
    }
    const double values[4] = {x, y, w, h};
    for (const double value : values) {
        const double rounded = std::floor(value + 0.5);
        if (rounded < static_cast<double>(INT_MIN) || rounded > static_cast<double>(INT_MAX)) {
            return LiveTrackedFrame{};
        }
    }
    const QRect frame = KWin::quantizeFrameForWitness(x, y, w, h);
    if (frame.width() <= 0 || frame.height() <= 0) {
        return LiveTrackedFrame{};
    }
    return LiveTrackedFrame{true, frame};
}

// Single fixed reason token for the computed active-border visibility.
// Order matches updateBorder() evaluation so exactly one token distinguishes
// the first suppressing gate: paint, endpoint, foreground match, window
// presence, deleted, minimized, fullscreen, maximized, then applet popup.
const char *activeBorderDiagReason(bool hasPaint, bool foregroundMatches, bool hasWindow, bool deleted, bool minimized, bool fullScreen, bool nativeMaximized,
    bool appletPopup, bool dbusAvailable)
{
    if (!dbusAvailable) {
        return "endpoint-unavailable";
    }
    if (!hasPaint) {
        return "no-presentation";
    }
    if (!foregroundMatches) {
        return "foreground-mismatch";
    }
    if (!hasWindow) {
        return "no-window";
    }
    if (deleted) {
        return "deleted";
    }
    if (minimized) {
        return "minimized";
    }
    if (fullScreen) {
        return "fullscreen";
    }
    if (nativeMaximized) {
        return "maximized";
    }
    if (appletPopup) {
        return "applet-popup";
    }
    return "eligible";
}

} // namespace

ActiveWindowBorderEffect::ActiveWindowBorderEffect()
    : m_isOpenGL(effects->isOpenGLCompositing())
    , m_borderItem(RectF(), BorderOutline())
    , m_stage(m_router)
    , m_groupBusName(QStringLiteral("omnitiler-active-border-endpoint"))
    , m_groupBus(QDBusConnection::connectToBus(QDBusConnection::SessionBus, m_groupBusName))
{
    ActiveBorderConfig::instance(QStringLiteral("kwinrc"));
    // The Plasma Colors KCM writes kdeglobals and broadcasts PaletteChanged
    // via notifyKcmChange; its color entries need not use KConfig::Notify.
    QDBusConnection::sessionBus().connect(QString(), QStringLiteral("/KGlobalSettings"),
        QStringLiteral("org.kde.KGlobalSettings"), QStringLiteral("notifyChange"), this,
        SLOT(onGlobalSettingsChanged(int, int)));
    updateOutline();
    updateGroupUnderlayFill();

    m_stage.resetStream();
    // Fail closed with no false endpoint expectation: the paint stays
    // unavailable/clear unless both the well-known service and object
    // register. A transient failure retries on later activation/reconfigure
    // events, never by timer. The ActiveBorder object binds the
    // effect-owned dedicated connection (cross-connection held replies).
    ensureEndpointsRegistered();
    if (!m_groupDbusAvailable) {
        m_stage.resetStream();
    }

    // Gesture observation is independent of rendering. Keep this one shared
    // lifecycle hookup set active even when the border cannot render.
    connect(effects, &EffectsHandler::windowDeleted, this, [this](EffectWindow *window) {
        unsubscribeMaximize(window);
        unsubscribeGroupVisibility(window);
        forgetGestureWindow(window);
        m_maximizedWindows.remove(window);
        // Independent layout removal (a deletion may arrive without a
        // prior close): the structural witness advances immediately like
        // the close path above.
        const Stage5Refresh layoutRefresh = m_stage.onLayoutChanged();
        if (!m_isOpenGL) {
            return;
        }
        applyStageRefresh(layoutRefresh);
        if (m_trackedWindow == window) {
            setTrackedWindow(nullptr);
        }
        updateBorder();
        updateGroupAnchorAndGeometry();
        updateGroupVisibility();
        emitPresentationTransitionDiag();
    });
    connect(effects, &EffectsHandler::windowClosed, this, [this](EffectWindow *window) {
        unsubscribeMaximize(window);
        unsubscribeGroupVisibility(window);
        forgetGestureWindow(window);
        m_maximizedWindows.remove(window);
        // Independent layout removal: the membership and drop target may
        // have changed with no frame signal, so the structural witness
        // advances immediately (the forget-gesture boundary above already
        // covered mover/gesture windows with its own bump; this one
        // carries the union floors). Pre-event coverage hides with no
        // repaint.
        const Stage5Refresh layoutRefresh = m_stage.onLayoutChanged();
        if (!m_isOpenGL) {
            return;
        }
        applyStageRefresh(layoutRefresh);
        updateBorder();
        updateGroupAnchorAndGeometry();
        updateGroupVisibility();
        emitPresentationTransitionDiag();
    });
    // Global maximize tracking and the gesture lifecycle observe every
    // window, including when the active border cannot render. Each observed
    // window seeds its committed maximizeMode() directly: windows already
    // maximized before effect load emit no transition, so the seed is
    // authoritative until native transition signals update it.
    for (EffectWindow *window : effects->stackingOrder()) {
        subscribeMaximize(window);
        subscribeGroupVisibility(window);
        attachGestureWindow(window);
    }
    connect(effects, &EffectsHandler::windowAdded, this, [this](EffectWindow *window) {
        subscribeMaximize(window);
        subscribeGroupVisibility(window);
        attachGestureWindow(window);
        // Independent layout add: membership behind the underlay and the
        // drop target behind the preview may have changed with no frame
        // signal, so the structural witness advances immediately (never a
        // frame signal for membership/target changes). The held preview
        // hides until the covering capture lands.
        const Stage5Refresh layoutRefresh = m_stage.onLayoutChanged();
        if (m_isOpenGL) {
            updateGroupAnchorAndGeometry();
            updateGroupVisibility();
            applyStageRefresh(layoutRefresh);
            emitPresentationTransitionDiag();
        }
    });
    // Lowest-stacked renderable anchor follows stacking and member
    // visibility changes; geometry remaps into the new anchor item
    // coordinates. Visibility gates stay unchanged.
    connect(effects, &EffectsHandler::stackingOrderChanged, this, [this]() {
        if (!m_isOpenGL) {
            return;
        }
        updateGroupAnchorAndGeometry();
        updateGroupVisibility();
        emitPresentationTransitionDiag();
    });
    // Activation recovery runs even when OpenGL rendering is off: the
    // gesture lifecycle stays useful without a visible border. Rendering
    // below stays OpenGL-gated; focus-clear ordering is preserved.
    connect(effects, &EffectsHandler::windowActivated, this, [this](EffectWindow *) {
        ensureEndpointsRegistered();
        if (!m_isOpenGL) {
            return;
        }
        onWindowActivated();
    });
    // Workspace-structure changes with no per-window signal: outputs and
    // desktops gained or lost, the active desktop switched, show-desktop
    // toggled, or output geometry changed. Only roster changes can retain
    // an existing border with an unchanged native anchor. All signals
    // still advance the original union scope and structural tick.
    connect(effects, &EffectsHandler::screenAdded, this, [this]() { onWorkspaceStructureChanged(); });
    connect(effects, &EffectsHandler::screenRemoved, this, [this]() { onWorkspaceStructureChanged(); });
    connect(effects, &EffectsHandler::desktopAdded, this, [this]() { onWorkspaceStructureChanged(true); });
    connect(effects, &EffectsHandler::desktopRemoved, this, [this]() { onWorkspaceStructureChanged(true); });
    connect(effects, &EffectsHandler::desktopChanged, this, [this]() { onWorkspaceStructureChanged(); });
    connect(effects, &EffectsHandler::showingDesktopChanged, this, [this]() { onWorkspaceStructureChanged(); });
    connect(effects, &EffectsHandler::virtualScreenGeometryChanged, this, [this]() { onWorkspaceStructureChanged(); });

    if (!m_isOpenGL) {
        return;
    }

    // Keep the active outline in the target window subtree so higher windows
    // occlude it normally instead of treating it as a screen-wide overlay.
    m_borderItem.setZ(-1);
    // Group underlay below every group member: filled translucent rectangle
    // anchored under the lowest-stacked renderable member WindowItem at Z=-2 so it
    // slides with the workspace and higher members occlude it normally.
    // A lower non-group window edge may be painted over where the extension
    // overlaps it (accepted). Detached (null parent) with no anchor so it
    // can never draw as a screen overlay; stays hidden there.
    m_groupItem.setParentItem(nullptr);
    m_groupItem.setZ(-2);
    m_groupItem.setVisible(false);

    // Independent drag-target preview above windows: filled translucent
    // rectangle (1x1 solid config-color image scaled to the stored rect).
    // Shown only for a held accepted preview with live gesture liveness
    // and a fresh paint; never gated on Meta, focus, or the group underlay.
    // Z=10 keeps it above windows within the overlay.
    updateDragPreviewFill();
    m_dragPreviewItem.setParentItem(effects->scene()->overlayItem());
    m_dragPreviewItem.setZ(10);
    m_dragPreviewItem.setVisible(false);

    connect(effects, &EffectsHandler::mouseChanged, this, &ActiveWindowBorderEffect::onMouseChanged);

    setTrackedWindow(effects->activeWindow());
    updateBorder();
    updateGroupAnchorAndGeometry();
    updateGroupVisibility();
}

ActiveWindowBorderEffect::~ActiveWindowBorderEffect()
{
    // The fence uninstalls itself on destruction (InputEventFilter contract),
    // so no live dispatch can arm a dying source. Owned by unique_ptr; reset
    // first to keep the original teardown order.
    m_gestureFence.reset();
    // Release only endpoints this effect registered, never an endpoint owned
    // elsewhere after a failed or partial registration. The ActiveBorder
    // endpoint tears down on its exact owned connection (unregister there,
    // then disconnect that named connection); the shared sessionBus is
    // untouched by the ActiveBorder teardown.
    // Gesture endpoint teardown on the same dedicated connection: release
    // the well-known name there, then destroy the source so a held waiter
    // completes explicitly unavailable instead of holding a stale snapshot.
    if (m_gestureDbusAvailable) {
        m_groupBus.unregisterObject(QStringLiteral("/com/omnitiler/Gesture"));
        m_groupBus.unregisterService(QStringLiteral("com.omnitiler.Gesture"));
    }
    m_gestureDbusAvailable = false;
    m_gestureSource.reset();
    if (m_groupDbusAvailable) {
        m_groupBus.unregisterObject(QStringLiteral("/com/omnitiler/ActiveBorder"));
        m_groupBus.unregisterService(QStringLiteral("com.omnitiler.ActiveBorder"));
    }
    // The stage holds a non-owning facts observer. Unbind it before the owner
    // is reset so no teardown path can reach a freed source.
    m_stage.bindFacts(nullptr);
    // A held script waiter is owned by the facts source on the well-known
    // object: destroying the object completes any pending waiter as
    // explicitly unavailable, so the script hides immediately instead of
    // holding a stale snapshot through its lease.
    m_groupDbusObject.reset();
    if (!m_groupBusName.isEmpty()) {
        QDBusConnection::disconnectFromBus(m_groupBusName);
    }
}

bool ActiveWindowBorderEffect::isActive() const
{
    // No paint callbacks: the scene graph owns item painting, so the effect
    // needs no slot in the per-frame chain.
    return false;
}

bool ActiveWindowBorderEffect::blocksDirectScanout() const
{
    // The scene's item/layer selection already accounts for the border,
    // underlay and preview items; no blanket fullscreen veto is needed.
    return false;
}

void ActiveWindowBorderEffect::reconfigure(ReconfigureFlags)
{
    ensureEndpointsRegistered();
    ActiveBorderConfig::self()->read();
    // A style configuration change is a published fact change: push the
    // live triple the effect renders with so a held waiter completes with
    // the same numbers. The source bumps only on material change.
    noteFactsStyle();
    // Reconfiguration can change what the held shapes mean (gap, width,
    // and extension expand core geometry): the structural witness advances
    // immediately so stale-regime paint hides until the covering capture
    // lands.
    const Stage5Refresh layoutRefresh = m_stage.onLayoutChanged();
    updateOutline();
    updateDragPreviewFill();
    updateGroupUnderlayFill();
    updateBorder();
    updateGroupAnchorAndGeometry();
    updateGroupVisibility();
    updateDragPreview();
    applyStageRefresh(layoutRefresh);
    emitPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::onGlobalSettingsChanged(int type, int)
{
    if (!m_accentCache.onGlobalSettingsChanged(type) || !m_isOpenGL || !ActiveBorderConfig::useThemeColor()) {
        return;
    }
    // Re-apply the current border state with the fresh accent. When the
    // ring is visible its outline changes and KWin's item setter damages
    // old/new bounds; when it is hidden the next update reads the fresh
    // cache entry.
    updateBorder();
}

QColor ActiveWindowBorderEffect::borderThemeAccent()
{
    // An explicit config override never reads or uses the theme accent.
    const bool useThemeColor = ActiveBorderConfig::useThemeColor();
    if (useThemeColor) {
        return m_accentCache.resolve([] {
            const KSharedConfigPtr colorConfig = KSharedConfig::openConfig(QStringLiteral("kdeglobals"));
            colorConfig->reparseConfiguration();
            return KColorScheme::isColorSetSupported(colorConfig, KColorScheme::Selection)
                ? KColorScheme(QPalette::Active, KColorScheme::Selection, colorConfig).background().color()
                : QColor();
        });
    }
    return QColor();
}

void ActiveWindowBorderEffect::updateOutline()
{
    m_borderItem.setOutline(ringOutlineForWidth(
        ActiveBorderConfig::borderWidth(), ActiveBorderConfig::borderRadius(), borderThemeAccent()));
}

void ActiveWindowBorderEffect::updateGroupUnderlayFill()
{
    QImage underlayImage(1, 1, QImage::Format_ARGB32);
    underlayImage.fill(ActiveBorderConfig::groupUnderlayColor());
    m_groupItem.setImage(underlayImage);
}

void ActiveWindowBorderEffect::updateGroupAnchorAndGeometry()
{
    if (!m_isOpenGL) {
        return;
    }
    // Anchor inputs come from the held accepted paint: the member id list
    // chooses the lowest-stacked renderable member, and the stored core
    // outer rect is consumed verbatim (the gap/width/extension expansion
    // already happened core-side in KWin logical units). Item anchoring
    // translates coordinate spaces (scene to anchor-local) without a second
    // outset, DPI factor, or device scaling.
    const bool hasPaint = m_router.paint.has && m_router.paint.underlayFound && !m_router.paint.underlayMembers.isEmpty()
        && m_groupDbusAvailable;
    EffectWindow *anchor = nullptr;
    bool sawMember = false;
    if (hasPaint) {
        // The order runs bottom-first: the first *renderable* member match
        // is the lowest-stacked painted member window. Bare-UUID string
        // compare only. WindowItem effective visibility covers
        // minimized/hidden members while preserving slide-painted
        // off-desktop windows. sawMember distinguishes no-member-match from
        // all-items-hidden.
        for (EffectWindow *candidate : effects->stackingOrder()) {
            if (candidate == nullptr || candidate->isDeleted()) {
                continue;
            }
            const QString bare = candidate->internalId().toString(QUuid::WithoutBraces);
            if (m_router.paint.underlayMembers.contains(bare)) {
                sawMember = true;
            }
            WindowItem *candidateItem = candidate->windowItem();
            if (candidateItem == nullptr || !candidateItem->isVisible()) {
                continue;
            }
            if (m_router.paint.underlayMembers.contains(bare)) {
                anchor = candidate;
                break;
            }
        }
    }
    m_presentationAnchorDiag = !m_router.paint.has ? "no-presentation"
        : (!m_router.paint.underlayFound ? "underlay-hidden"
            : (m_router.paint.underlayMembers.isEmpty() ? "no-members"
                : (anchor != nullptr ? "selected" : (sawMember ? "all-items-hidden" : "no-member-match"))));
    EffectWindow *oldAnchor = m_groupAnchor;
    if (oldAnchor != anchor && oldAnchor != nullptr) {
        // The current anchor's own frame move remaps below; the old anchor
        // stops remapping on change/clear. QObject destruction auto-drops
        // its connections, so a nulled QPointer needs no manual disconnect.
        disconnect(oldAnchor, &EffectWindow::windowFrameGeometryChanged, this,
            &ActiveWindowBorderEffect::updateGroupAnchorAndGeometry);
        disconnect(oldAnchor, &EffectWindow::windowFrameGeometryChanged, this,
            &ActiveWindowBorderEffect::updateGroupVisibility);
    }
    m_groupAnchor = anchor;
    if (oldAnchor != anchor && anchor != nullptr) {
        // Remap the stored scene outer into the new anchor item coordinates
        // on frame moves without a fresh payload; the parented subtree still
        // slides with the workspace. Visibility stays gated by the existing
        // paint/foreground/veto flow. Connected even before the item check so
        // a later-mapped windowItem still remaps on its next frame change.
        connect(anchor, &EffectWindow::windowFrameGeometryChanged, this,
            &ActiveWindowBorderEffect::updateGroupAnchorAndGeometry);
        connect(anchor, &EffectWindow::windowFrameGeometryChanged, this,
            &ActiveWindowBorderEffect::updateGroupVisibility);
    }
    WindowItem *anchorItem = anchor ? anchor->windowItem() : nullptr;
    if (!hasPaint || anchor == nullptr || anchorItem == nullptr) {
        m_groupItem.setParentItem(nullptr);
        return;
    }
    // Consumed verbatim: the core outer rect already includes the border
    // gap, border width, and resolved extension in KWin logical units. Only
    // the space translation (scene to anchor-local) happens here.
    const QRectF outerRect(static_cast<qreal>(m_router.paint.underlayOuter.x()),
        static_cast<qreal>(m_router.paint.underlayOuter.y()), static_cast<qreal>(m_router.paint.underlayOuter.width()),
        static_cast<qreal>(m_router.paint.underlayOuter.height()));
    const RectF mapped = anchorItem->mapFromScene(outerRect);
    m_groupItem.setParentItem(anchorItem);
    m_groupItem.setZ(-2);
    m_groupItem.setPosition(QPointF(mapped.x(), mapped.y()));
    m_groupItem.setSize(QSizeF(mapped.width(), mapped.height()));
}

void ActiveWindowBorderEffect::setTrackedWindow(EffectWindow *window)
{
    if (m_trackedWindow == window) {
        return;
    }
    if (m_trackedWindow) {
        // Disconnect only the tracked-window signals. Global maximize
        // subscriptions stay connected across tracked switches.
        disconnect(m_trackedWindow, &EffectWindow::windowFrameGeometryChanged, this,
            &ActiveWindowBorderEffect::onTrackedFrameChanged);
        disconnect(m_trackedOutputConnection);
        m_trackedOutputConnection = QMetaObject::Connection{};
        disconnect(m_trackedScaleConnection);
        m_trackedScaleConnection = QMetaObject::Connection{};
        disconnect(m_trackedGeometryConnection);
        m_trackedGeometryConnection = QMetaObject::Connection{};
        m_trackedOutput.clear();
        disconnect(m_trackedWindow, &EffectWindow::minimizedChanged, this, &ActiveWindowBorderEffect::updateBorder);
        disconnect(m_trackedWindow, &EffectWindow::windowFullScreenChanged, this,
            &ActiveWindowBorderEffect::updateBorder);
        disconnect(m_trackedWindow, &EffectWindow::windowFullScreenChanged, this,
            &ActiveWindowBorderEffect::onTrackedFullscreenChanged);
        disconnect(m_trackedWindow, &EffectWindow::minimizedChanged, this,
            &ActiveWindowBorderEffect::updateGroupVisibility);
        disconnect(m_trackedWindow, &EffectWindow::windowFullScreenChanged, this,
            &ActiveWindowBorderEffect::updateGroupVisibility);
    }
    m_trackedWindow = window;
    if (m_trackedWindow) {
        m_borderItem.setParentItem(m_trackedWindow->windowItem());
        // Frame moves dirty the border paint (finding F): the stored scene
        // rect may be stale, so the ring hides until a strictly newer
        // accepted paint arrives.
        connect(m_trackedWindow, &EffectWindow::windowFrameGeometryChanged, this, &ActiveWindowBorderEffect::onTrackedFrameChanged);
        // Output moves retarget the tracked-output subscriptions below and
        // run one structural invalidation: the held shapes were computed
        // for the previous output and scale. The Window::outputChanged
        // signal carries the old output on 6.8 and no argument on 6.6; the
        // argless lambda compiles against both.
        try {
            if (Window *inner = m_trackedWindow->window()) {
                m_trackedOutputConnection = connect(inner, &Window::outputChanged, this, [this]() {
                    retargetTrackedOutput();
                    const Stage5Refresh refresh = m_stage.onLayoutChanged();
                    if (!m_isOpenGL) {
                        return;
                    }
                    applyStageRefresh(refresh);
                    emitPresentationTransitionDiag();
                });
            }
        } catch (...) {
        }
        connect(m_trackedWindow, &EffectWindow::minimizedChanged, this, &ActiveWindowBorderEffect::updateBorder);
        connect(m_trackedWindow, &EffectWindow::windowFullScreenChanged, this, &ActiveWindowBorderEffect::updateBorder);
        // Fullscreen-mode transitions (enter or exit) invalidate across all
        // scopes plus the preview, so no stale pre-enter/pre-exit paint
        // applies until fresh covering paint arrives. The immediate
        // hide-only vetoes in updateBorder/updateGroupVisibility stay.
        connect(m_trackedWindow, &EffectWindow::windowFullScreenChanged, this, &ActiveWindowBorderEffect::onTrackedFullscreenChanged);
        // Own active tracked signals update group visibility immediately so
        // hidden transitions hide while held without waiting for pointer
        // movement. Allowed effect conventions only: no polling, timers,
        // interception, or extra rendering.
        connect(m_trackedWindow, &EffectWindow::minimizedChanged, this, &ActiveWindowBorderEffect::updateGroupVisibility);
        connect(m_trackedWindow, &EffectWindow::windowFullScreenChanged, this, &ActiveWindowBorderEffect::updateGroupVisibility);
    } else {
        // No tracked window: detach from the scene graph entirely (null
        // parent, like the group underlay with no anchor) so the hidden
        // ring is never visited or damaged as a screen overlay. The item
        // is a value member with effect lifetime, so detaching only
        // reparents; the next tracked window re-parents it above.
        m_borderItem.setParentItem(nullptr);
    }
    retargetTrackedOutput();
}

void ActiveWindowBorderEffect::retargetTrackedOutput()
{
    // Tracked-output retarget (verified at both pins: EffectWindow::screen
    // plus LogicalOutput scale/geometryChanged/scaleChanged): the inner
    // Window output is authoritative, falling back to the EffectWindow
    // screen when the inner window is unavailable. The output (not the
    // config) owns the live scale the border anchor proves against; any
    // output or scale change reaches the router as a structural event.
    disconnect(m_trackedScaleConnection);
    m_trackedScaleConnection = QMetaObject::Connection{};
    disconnect(m_trackedGeometryConnection);
    m_trackedGeometryConnection = QMetaObject::Connection{};
    m_trackedOutput.clear();
    LogicalOutput *output = nullptr;
    if (m_trackedWindow != nullptr && !m_trackedWindow->isDeleted()) {
        try {
            if (Window *inner = m_trackedWindow->window()) {
                output = inner->output();
            }
        } catch (...) {
            output = nullptr;
        }
        if (output == nullptr) {
            try {
                output = m_trackedWindow->screen();
            } catch (...) {
                output = nullptr;
            }
        }
    }
    if (output == nullptr) {
        return;
    }
    m_trackedOutput = output;
    m_trackedScaleConnection = connect(output, &LogicalOutput::scaleChanged, this,
        &ActiveWindowBorderEffect::onTrackedOutputChanged);
    m_trackedGeometryConnection = connect(output, &LogicalOutput::geometryChanged, this,
        &ActiveWindowBorderEffect::onTrackedOutputChanged);
}

void ActiveWindowBorderEffect::onTrackedOutputChanged()
{
    // Output or scale change without a frame: the held shapes were computed
    // for the previous output and scale, so the existing structural route
    // (union scope plus tick, chain clear) hides them until the covering
    // capture lands. No skipped bump, no chain advance.
    const Stage5Refresh refresh = m_stage.onLayoutChanged();
    if (!m_isOpenGL) {
        return;
    }
    applyStageRefresh(refresh);
    emitPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::subscribeMaximize(EffectWindow *window)
{
    if (window == nullptr || m_maximizeSubscribed.contains(window)) {
        return;
    }
    m_maximizeSubscribed.insert(window);
    connect(window, &EffectWindow::windowMaximizedStateAboutToChange, this,
        [this](EffectWindow *changed, bool horizontal, bool vertical) {
            // KWin supplies the target state before geometry changes. Hide
            // before entering maximize, but defer restoration until the
            // changed signal so the border uses the restored frame.
            if (horizontal || vertical) {
                updateMaximizedState(changed, true, false);
            }
        });
    connect(window, &EffectWindow::windowMaximizedStateChanged, this,
        [this](EffectWindow *changed, bool horizontal, bool vertical) {
            updateMaximizedState(changed, horizontal || vertical, true);
        });
    // Direct-read seed from the native committed maximizeMode(): until a
    // Wayland client acknowledges its maximize configure it stays rendered
    // at normal geometry. Acknowledgement updates committed mode through the
    // changed signal; about-to-change can still hide earlier on a request.
    // A null inner window seeds normal.
    // Native transition signals stay authoritative after this seed. The seed
    // feeds the hide-only veto below, never a visibility derivation.
    bool seededMaximized = false;
    try {
        if (Window *inner = window->window()) {
            seededMaximized = inner->maximizeMode() != 0;
        }
    } catch (...) {
        seededMaximized = false;
    }
    if (seededMaximized) {
        m_maximizedWindows.insert(window);
    } else {
        m_maximizedWindows.remove(window);
    }
    bool seedFullScreen = false;
    try {
        seedFullScreen = window->isFullScreen();
    } catch (...) {
        seedFullScreen = false;
    }
    // Bounded per-window observation seed log: two scalars only, no native
    // identifiers, geometry, or payload.
    try {
        logActiveBorderDiag(QStringLiteral("omnitiler:active-border:observe-seed maximized=%1 fullscreen=%2")
                .arg(seededMaximized ? 1 : 0)
                .arg(seedFullScreen ? 1 : 0));
    } catch (...) {
    }
}

void ActiveWindowBorderEffect::unsubscribeMaximize(EffectWindow *window)
{
    if (window == nullptr || !m_maximizeSubscribed.remove(window)) {
        return;
    }
    disconnect(window, &EffectWindow::windowMaximizedStateAboutToChange, this, nullptr);
    disconnect(window, &EffectWindow::windowMaximizedStateChanged, this, nullptr);
}

void ActiveWindowBorderEffect::subscribeGroupVisibility(EffectWindow *window)
{
    if (window == nullptr || m_groupVisibilitySubscribed.contains(window)) {
        return;
    }
    m_groupVisibilitySubscribed.insert(window);
    // Existing public visibility signals only. Frame changes are observed
    // on the same per-window set: any held member frame change dirties
    // the underlay (finding F), since the published outer depends on every
    // member, not just the anchor. Fullscreen transitions and desktop
    // membership changes are structural too (no frame signal carries
    // them); the handlers below skip nothing by membership.
    connect(window, &EffectWindow::minimizedChanged, this, &ActiveWindowBorderEffect::onGroupMemberVisibilityChanged);
    connect(window, &EffectWindow::windowHiddenChanged, this, &ActiveWindowBorderEffect::onGroupMemberVisibilityChanged);
    connect(window, &EffectWindow::windowFrameGeometryChanged, this, &ActiveWindowBorderEffect::onGroupMemberFrameChanged);
    connect(window, &EffectWindow::windowFullScreenChanged, this, &ActiveWindowBorderEffect::onGroupMemberFullscreenChanged);
    connect(window, &EffectWindow::windowDesktopsChanged, this, &ActiveWindowBorderEffect::onGroupMemberDesktopsChanged);
}

void ActiveWindowBorderEffect::unsubscribeGroupVisibility(EffectWindow *window)
{
    if (window == nullptr || !m_groupVisibilitySubscribed.remove(window)) {
        return;
    }
    // Precise method-pointer disconnects: minimizedChanged is shared with
    // the tracked-window signals, which must survive.
    disconnect(window, &EffectWindow::minimizedChanged, this, &ActiveWindowBorderEffect::onGroupMemberVisibilityChanged);
    disconnect(window, &EffectWindow::windowHiddenChanged, this, &ActiveWindowBorderEffect::onGroupMemberVisibilityChanged);
    disconnect(window, &EffectWindow::windowFrameGeometryChanged, this, &ActiveWindowBorderEffect::onGroupMemberFrameChanged);
    disconnect(window, &EffectWindow::windowFullScreenChanged, this, &ActiveWindowBorderEffect::onGroupMemberFullscreenChanged);
    disconnect(window, &EffectWindow::windowDesktopsChanged, this, &ActiveWindowBorderEffect::onGroupMemberDesktopsChanged);
}

void ActiveWindowBorderEffect::onGroupMemberFrameChanged(EffectWindow *window)
{
    if (window == nullptr || window->isDeleted()) {
        return;
    }
    // Dedup: the tracked window is always group-subscribed, so its frame
    // fires this slot too on the same emission; the tracked route already
    // bumped once with the union scope, so this event records nothing
    // more. Splitting by exact window identity keeps one frame to one
    // bump regardless of slot order.
    if (window == m_trackedWindow) {
        return;
    }
    // Genuine mover motion (live gesture identity plus the interactive
    // flag) takes the monotonic-only route; every other subscribed frame
    // is structural.
    const auto host = m_borderItem.isVisible() ? currentHostView(true) : Stage5HostView{};
    const Stage5Refresh refresh =
        isGenuineMoverFrame(window) ? m_stage.onMotionFrame(false, host) : m_stage.onMemberFrame(host);
    if (!m_isOpenGL) {
        return;
    }
    applyStageRefresh(refresh);
    emitPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::onGroupMemberVisibilityChanged(EffectWindow *window)
{
    if (window == nullptr || window->isDeleted()) {
        return;
    }
    // Visibility is structural: minimize/restore or hide/show changes
    // membership behind the underlay and may hide the drop target with no
    // frame signal, so the causal witness advances plus the structural
    // tick unconditionally (hidden members, cleared lists, and
    // pre-first-paint windows all count; a skipped bump would let an
    // in-flight older-covered paint resurrect a stale preview). The stage
    // still re-anchors only for held members via the extracted route.
    // Never logged.
    const QString bare = window->internalId().toString(QUuid::WithoutBraces);
    const Stage5Refresh refresh = m_stage.onVisibilityChanged(bare);
    if (!m_isOpenGL) {
        return;
    }
    applyStageRefresh(refresh);
    emitPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::onGroupMemberFullscreenChanged(EffectWindow *window)
{
    if (window == nullptr || window->isDeleted()) {
        return;
    }
    // Dedup: the tracked window's fullscreen transition already bumped
    // once via onTrackedFullscreenChanged on the same emission.
    if (window == m_trackedWindow) {
        return;
    }
    // An untracked window's fullscreen transition (enter or exit) is
    // structural with no frame signal: union scope plus the structural
    // tick, published so the next actual facts capture covers it.
    const Stage5Refresh refresh = m_stage.onFullscreenChanged();
    if (!m_isOpenGL) {
        return;
    }
    applyStageRefresh(refresh);
    emitPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::onGroupMemberDesktopsChanged(EffectWindow *window)
{
    if (window == nullptr || window->isDeleted()) {
        return;
    }
    // A window entering or leaving a virtual desktop changes membership
    // behind the underlay and the drop target set with no frame signal:
    // union scope plus the structural tick, published so the next actual
    // facts capture covers it.
    const bool mayPreserve = window != m_trackedWindow && m_borderItem.isVisible();
    const Stage5Refresh refresh = mayPreserve ? m_stage.onLayoutChanged(currentHostView(true)) : m_stage.onLayoutChanged();
    if (!m_isOpenGL) {
        return;
    }
    applyStageRefresh(refresh);
    emitPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::onWorkspaceStructureChanged(bool rosterOnly)
{
    // The witness advances even without OpenGL (facts truth for captures).
    const bool mayPreserve = rosterOnly && m_borderItem.isVisible();
    const Stage5Refresh refresh = mayPreserve ? m_stage.onLayoutChanged(currentHostView(true)) : m_stage.onLayoutChanged();
    if (!m_isOpenGL) {
        return;
    }
    applyStageRefresh(refresh);
    emitPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::updateGroupMoveArm(EffectWindow *window)
{
    // Capture is move-vs-resize only: any interactive-move Started records
    // the exact window (latest gesture wins). Display stays gated on the
    // live liveness below plus the held accepted paint, so an ended gesture
    // never shows a stale preview. A same-window resize Started clears a
    // stale own arm instead of retaining it.
    bool isMove = false;
    try {
        if (Window *inner = window->window()) {
            isMove = inner->isInteractiveMove();
        }
    } catch (...) {
        isMove = false;
    }
    if (!isMove) {
        if (m_groupMoveWindow == window) {
            m_groupMoveWindow.clear();
            updateDragPreview();
            emitPresentationTransitionDiag();
        }
        return;
    }
    m_groupMoveWindow = window;
    updateDragPreview();
    emitPresentationTransitionDiag();
}

bool ActiveWindowBorderEffect::groupMoveLiveNow() const
{
    const EffectWindow *dragged = m_groupMoveWindow;
    if (dragged == nullptr || dragged->isDeleted()) {
        return false;
    }
    return true;
}

bool ActiveWindowBorderEffect::isGenuineMoverFrame(EffectWindow *window) const
{
    // Genuine mover-motion classification by live gesture identity plus the
    // live interactive-move flag (never timing, geometry, cursor position,
    // or assumed state): the changed window names the currently open
    // gesture window and its inner window holds an interactive move. A
    // resize drag, scripted move, post-finish stray, or unreadable live
    // state is structural, never motion. Window identities are never
    // logged.
    if (window == nullptr || window->isDeleted()) {
        return false;
    }
    if (m_gestureSource == nullptr || !m_gestureSource->hasOpen()) {
        return false;
    }
    const QString openId = m_gestureSource->openWin();
    if (openId.isEmpty()) {
        return false;
    }
    QString bare;
    try {
        bare = window->internalId().toString(QUuid::WithoutBraces);
    } catch (...) {
        return false;
    }
    bool interactiveMove = false;
    try {
        if (Window *inner = window->window()) {
            interactiveMove = !inner->isDeleted() && inner->isInteractiveMove();
        }
    } catch (...) {
        return false;
    }
    return classifyMoverMotion(bare, openId, true, interactiveMove);
}

void ActiveWindowBorderEffect::attachGestureWindow(EffectWindow *window)
{
    if (window == nullptr || m_gestureAttached.contains(window)) {
        return;
    }
    m_gestureAttached.insert(window);
    connect(window, &EffectWindow::windowStartUserMovedResized, this, [this](EffectWindow *moved) {
        onGestureDragStart(moved);
    });
    connect(window, &EffectWindow::windowStepUserMovedResized, this, [this](EffectWindow *moved) {
        onGestureDragStep(moved);
    });
    connect(window, &EffectWindow::windowFinishUserMovedResized, this, [this](EffectWindow *moved) {
        onGestureDragFinish(moved);
    });
}

void ActiveWindowBorderEffect::forgetGestureWindow(EffectWindow *window)
{
    if (window == nullptr) {
        return;
    }
    // Window removed mid-gesture: drop the open gesture by its tracked
    // identity (never read a possibly deleted window) without inventing a
    // terminal. No-op when nothing was open. Removal also clears the exact
    // tracked move window plus the held drop-preview latch, so no later
    // paint may arrive to clear a stale preview for a dead window. Every
    // dropped lifecycle is a gesture boundary: the counter is native facts
    // lifecycle, not the renderer move latch.
    if (m_groupMoveWindow == window) {
        m_groupMoveWindow.clear();
        applyStageRefresh(m_stage.onGestureBoundary());
        emitPresentationTransitionDiag();
    }
    if (m_gestureSource != nullptr) {
        const QString id = m_gestureWinIds.take(window);
        if (!id.isEmpty() && m_gestureSource->gestureAborted(id)) {
            applyStageRefresh(m_stage.onGestureBoundary());
            emitGestureDiag("aborted", "dropped");
        }
    } else {
        m_gestureWinIds.remove(window);
    }
    m_gestureAttached.remove(window);
}

void ActiveWindowBorderEffect::onGestureDragStart(EffectWindow *window)
{
    if (window == nullptr || window->isDeleted() || m_gestureSource == nullptr) {
        return;
    }
    Window *inner = window->window();
    if (inner == nullptr || inner->isDeleted()) {
        return;
    }
    // Native move-vs-resize classification from the live gesture flags
    // (never assumed): a started move loop carries modal-move truth.
    const bool isMove = inner->isInteractiveMove();
    if (!isMove && !inner->isInteractiveResize()) {
        // Not a tracked move/resize start: a refused/unsupported new start
        // must not leave an older same-window open lifecycle to receive a
        // later Esc/finish. Drop it without a terminal: the missed finish
        // is an observation gap, never a fabricated outcome. A dropped
        // older lifecycle is still a gesture boundary for the witness.
        const QString unsupportedId =
            QString::fromUtf8(window->internalId().toString(QUuid::WithoutBraces).toUtf8());
        if (!unsupportedId.isEmpty() && m_gestureSource->gestureAborted(unsupportedId)) {
            applyStageRefresh(m_stage.onGestureBoundary());
            emitGestureDiag("refused", "idle");
        }
        return;
    }
    // A new gesture drops any held drop-preview latch immediately: the
    // latch belongs to exactly one live gesture, and a late
    // previous-gesture paint must not reseed the new one. The same-anchor
    // border chain advances by event proof only when the boundary window
    // is the live tracked window; any other window clears it (foreground
    // facts alone from an unrelated gesture must not preserve it).
    if (window == m_trackedWindow) {
        applyStageRefresh(m_stage.onGestureBoundary(currentHostView()));
    } else {
        applyStageRefresh(m_stage.onGestureBoundary());
    }
    updateGroupMoveArm(window);
    const QString id =
        QString::fromUtf8(window->internalId().toString(QUuid::WithoutBraces).toUtf8());
    m_gestureWinIds.insert(window, id);
    const GesturePointer pointer = gesturePointerNow();
    const QString kind = isMove ? QStringLiteral("move") : QStringLiteral("resize");
    const quint64 serial =
        m_gestureSource->gestureStarted(id, kind, gestureMoveResizeRect(window), pointer.has, pointer.point, isMove);
    if (serial == 0) {
        // Refused (bad window identity, unknown kind, out-of-bound frame,
        // or serial exhaustion): same fail-closed drop of the older
        // same-window open lifecycle, never a terminal. A dropped older
        // lifecycle is still a gesture boundary for the witness.
        if (m_gestureSource->gestureAborted(id)) {
            applyStageRefresh(m_stage.onGestureBoundary());
        }
        m_gestureWinIds.remove(window);
        emitGestureDiag("refused", "idle");
        return;
    }
    emitGestureDiag("started", isMove ? "move" : "resize");
}

void ActiveWindowBorderEffect::onGestureDragStep(EffectWindow *window)
{
    if (window == nullptr || window->isDeleted() || m_gestureSource == nullptr) {
        return;
    }
    const QString id = m_gestureWinIds.value(window);
    if (id.isEmpty()) {
        return;
    }
    const GesturePointer pointer = gesturePointerNow();
    m_gestureSource->gestureCursor(id, pointer.has, pointer.point);
}

void ActiveWindowBorderEffect::onGestureDragFinish(EffectWindow *window)
{
    // Finish/cancel always ends the authoritative gesture lifecycle when
    // one names this window (move and resize alike): preview hiding never
    // depends on verdict success or readable geometry, and the counter is
    // native facts lifecycle, not the renderer move latch. Pending
    // cancellation semantics are untouched (the finish below is unchanged).
    bool boundary = false;
    if (window != nullptr && m_groupMoveWindow == window) {
        m_groupMoveWindow.clear();
        boundary = true;
    }
    if (window != nullptr && !window->isDeleted() && m_gestureSource != nullptr) {
        const QString id = m_gestureWinIds.value(window);
        if (!id.isEmpty()) {
            // The fence arm (if an Esc reached InteractiveMoveResize during
            // this gesture) is consumed synchronously here, in the same
            // dispatch the builtin filter ended: armed finishes Cancelled,
            // all others Released.
            const GesturePointer pointer = gesturePointerNow();
            const GesturePhase phase = m_gestureSource->gestureFinished(id, pointer.has, pointer.point);
            if (phase != GesturePhase::Idle) {
                boundary = true;
                emitGestureDiag("finished", gesturePhaseName(phase));
            }
        }
    }
    if (boundary) {
        // Released/cancelled finishes preserve the same-anchor chain only
        // when the finishing window is the live tracked window; deleted,
        // foreign, or untracked windows clear (unknown facts).
        if (window != nullptr && window == m_trackedWindow && !window->isDeleted()) {
            applyStageRefresh(m_stage.onGestureBoundary(currentHostView()));
        } else {
            applyStageRefresh(m_stage.onGestureBoundary());
        }
        emitPresentationTransitionDiag();
    }
}

void ActiveWindowBorderEffect::noteGestureEsc()
{
    // Fence arm only, and only when the exact currently active native
    // move/resize window matches the tracked open native identity in an
    // interactive mode: a stray Esc (no gesture, another window, or a mode
    // that already ended) never arms a future or foreign lifecycle. The
    // store additionally drops the arm when nothing is open and every
    // begin clears it, so a refused or unsupported start can never leave an
    // older same-window open armed for a later Esc.
    if (m_gestureSource == nullptr || !m_gestureSource->hasOpen()) {
        return;
    }
    Window *native = nullptr;
    try {
        if (workspace() != nullptr) {
            native = workspace()->moveResizeWindow();
        }
    } catch (...) {
        return;
    }
    if (native == nullptr || native->isDeleted()) {
        return;
    }
    try {
        if (!native->isInteractiveMove() && !native->isInteractiveResize()) {
            return;
        }
    } catch (...) {
        return;
    }
    QString nativeId;
    try {
        nativeId = QString::fromUtf8(native->internalId().toString(QUuid::WithoutBraces).toUtf8());
    } catch (...) {
        return;
    }
    if (nativeId.isEmpty() || nativeId != m_gestureSource->openWin()) {
        return;
    }
    m_gestureSource->armEsc();
}

void ActiveWindowBorderEffect::onWindowActivated()
{
    // Production activation route: display-only hide preserving
    // order/invalidation evidence, then the causal bump, then tracked
    // window plus visibility refresh including the drag preview (a stale
    // preview must hide immediately, not on the next paint). The
    // windowActivated signal delegates here directly; the offline gate
    // pins this exact body.
    const Stage5Refresh refresh = m_stage.onActivation();
    setTrackedWindow(effects->activeWindow());
    applyStageRefresh(refresh);
    emitPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::onTrackedFrameChanged()
{
    // Single union route (Border plus Underlay: the tracked window is
    // always group-subscribed): one frame advances the witness exactly
    // once; the member slot skips the tracked window on the same emission.
    // Genuine mover motion takes the monotonic-only route (the
    // same-gesture preview persists); every other tracked frame is
    // structural. Both carry the live anchor facts so the border chain can
    // continue by event proof; the router still clears on any gap, source
    // change, or identity/eligibility/output-scale mismatch.
    const Stage5HostView host = currentHostView();
    const Stage5Refresh refresh =
        isGenuineMoverFrame(m_trackedWindow) ? m_stage.onMotionFrame(true, host) : m_stage.onTrackedFrame(host);
    if (!m_isOpenGL) {
        return;
    }
    applyStageRefresh(refresh);
    emitPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::onTrackedFullscreenChanged()
{
    // The tracked (active) window fullscreen state flipped (enter or exit):
    // bump the causal witness across all scopes first (observed facts,
    // never display state), publish so the next actual facts capture
    // covers it, then refresh every surface until fresh covering paint
    // arrives. The immediate hide-only vetoes already hide in both
    // directions; this rejects stale pre-enter/pre-exit paints by order
    // and coverage.
    const Stage5Refresh refresh = m_stage.onFullscreenChanged();
    if (!m_isOpenGL) {
        return;
    }
    applyStageRefresh(refresh);
    emitPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::updateMaximizedState(EffectWindow *window, bool maximized, bool committed)
{
    if (window == nullptr) {
        return;
    }
    const bool changed = maximized != m_maximizedWindows.contains(window);
    if (maximized) {
        m_maximizedWindows.insert(window);
    } else {
        m_maximizedWindows.remove(window);
    }
    // A committed axes change (including partial to full) may change core
    // border eligibility without moving the frame or changing focus.
    // An early entry veto and the later commit are distinct native events.
    LogicalOutput *anchorOutput = liveTrackedOutput(m_trackedWindow);
    LogicalOutput *changedOutput = liveTrackedOutput(window);
    if ((changed || committed) && (window == m_trackedWindow
            || (m_trackedWindow && (!anchorOutput || !changedOutput || anchorOutput == changedOutput)))) {
        const Stage5Refresh refresh = m_stage.onLayoutChanged();
        if (m_isOpenGL) {
            applyStageRefresh(refresh);
            emitPresentationTransitionDiag();
        }
    }
    if (m_trackedWindow == window) {
        updateBorder();
        // A displayed paint must hide immediately on maximize and may only
        // return on the restore transition; the live veto below keeps a
        // maximized-before-paint window from ever showing it.
        updateGroupVisibility();
        updateDragPreview();
    }
}

void ActiveWindowBorderEffect::logActiveBorderDiag(const QString &message)
{
    // Diagnostic path only: swallow every failure and never branch caller
    // behavior on logging. Bounded fixed-token message built by callers.
    try {
        qCInfo(lcActiveBorder).noquote() << message;
    } catch (...) {
    }
}

void ActiveWindowBorderEffect::emitActiveBorderEndpoint()
{
    try {
        logActiveBorderDiag(QStringLiteral("omnitiler:active-border:endpoint available=%1")
                .arg(m_groupDbusAvailable ? 1 : 0));
    } catch (...) {
    }
}

void ActiveWindowBorderEffect::emitGestureDiag(const char *outcome, const char *detail)
{
    // Redacted transition diagnostic only: outcome plus a closed-vocabulary
    // detail (kind or phase). Never carries coordinates, identities, serials,
    // or geometry.
    try {
        logActiveBorderDiag(QStringLiteral("omnitiler:drag-gesture:gesture outcome=%1 detail=%2")
                .arg(QString::fromUtf8(outcome))
                .arg(QString::fromUtf8(detail)));
    } catch (...) {
    }
}

void ActiveWindowBorderEffect::emitGestureEndpoint()
{
    try {
        logActiveBorderDiag(QStringLiteral("omnitiler:drag-gesture:endpoint available=%1")
                .arg(m_gestureDbusAvailable ? 1 : 0));
    } catch (...) {
    }
}

bool ActiveWindowBorderEffect::ensureGestureEndpointRegistered()
{
    // Gesture endpoint on the effect-owned dedicated connection (same bus,
    // same topology as the ActiveBorder endpoint), so held WaitGesture
    // replies route cross-connection instead of hitting the local-loop
    // limit. Independent of the ActiveBorder endpoint outcome, like the
    // group endpoint is of the gesture outcome.
    if (!m_groupBus.isConnected()) {
        if (!m_groupBusName.isEmpty()) {
            QDBusConnection::disconnectFromBus(m_groupBusName);
            m_groupBus = QDBusConnection::connectToBus(QDBusConnection::SessionBus, m_groupBusName);
        }
        if (!m_groupBus.isConnected()) {
            return false;
        }
        // A (re)connected bus invalidates the previous binding: the source
        // holds exactly the registering connection, so rebind and re-mint
        // the instance (the script treats it as unknown until fresh facts).
        m_gestureSource.reset();
        m_gestureDbusAvailable = false;
    } else if (m_gestureDbusAvailable && m_gestureSource != nullptr) {
        return true;
    }
    if (m_gestureSource == nullptr) {
        m_gestureSource = std::make_unique<GestureFactsSource>(m_groupBus);
    }
    bool serviceOk = false;
    bool objectOk = false;
    if (ensureDbusEndpointOn(m_groupBus, QStringLiteral("com.omnitiler.Gesture"),
            QStringLiteral("/com/omnitiler/Gesture"), m_gestureSource.get(), &serviceOk, &objectOk)) {
        m_gestureDbusAvailable = true;
        emitGestureEndpoint();
        return true;
    }
    if (!m_gestureEndpointFailedLogged) {
        m_gestureEndpointFailedLogged = true;
        logActiveBorderDiag(QStringLiteral("omnitiler:drag-gesture:endpoint stage=failed service=%1 object=%2")
                .arg(serviceOk ? 1 : 0)
                .arg(objectOk ? 1 : 0));
        emitGestureEndpoint();
    }
    return false;
}

void ActiveWindowBorderEffect::ensureGestureFence()
{
    // Late install when input redirection was null at construction. Passive
    // observer only: never grabs, consumes, or modifies events.
    if (m_gestureFence != nullptr) {
        return;
    }
    if (input() == nullptr) {
        return;
    }
    m_gestureFence = std::make_unique<GestureEscFence>(this);
    input()->installInputEventFilter(m_gestureFence.get());
}

bool ActiveWindowBorderEffect::ensureDbusEndpoint(
    const QString &service, const QString &path, QObject *object, bool *serviceOkOut, bool *objectOkOut)
{
    QDBusConnection bus = QDBusConnection::sessionBus();
    return ensureDbusEndpointOn(bus, service, path, object, serviceOkOut, objectOkOut);
}

bool ActiveWindowBorderEffect::ensureDbusEndpointOn(
    QDBusConnection &bus, const QString &service, const QString &path, QObject *object, bool *serviceOkOut, bool *objectOkOut)
{
    bool serviceOk = false;
    bool objectOk = false;
    if (bus.isConnected() && object != nullptr) {
        serviceOk = bus.registerService(service);
        objectOk = bus.registerObject(path, object, QDBusConnection::ExportScriptableContents);
        if (serviceOk && objectOk) {
            if (serviceOkOut != nullptr) {
                *serviceOkOut = true;
            }
            if (objectOkOut != nullptr) {
                *objectOkOut = true;
            }
            return true;
        }
        // Partial success rolls back only what this attempt acquired, so an
        // endpoint owned elsewhere is never unregistered here.
        if (objectOk) {
            bus.unregisterObject(path);
        }
        if (serviceOk) {
            bus.unregisterService(service);
        }
    }
    if (serviceOkOut != nullptr) {
        *serviceOkOut = serviceOk;
    }
    if (objectOkOut != nullptr) {
        *objectOkOut = objectOk;
    }
    return false;
}

bool ActiveWindowBorderEffect::ensureGroupEndpointRegistered()
{
    // Establish the effect-owned dedicated connection once: a distinct
    // connection to the same session bus (unique internal name, never the
    // shared sessionBus handle), so held WaitPresentationFacts replies
    // route cross-connection instead of hitting the local-loop limit.
    if (!m_groupBus.isConnected()) {
        // Stale named handle: drop it before a fresh connect so the name
        // is never double-registered.
        if (!m_groupBusName.isEmpty()) {
            QDBusConnection::disconnectFromBus(m_groupBusName);
            m_groupBus = QDBusConnection::connectToBus(QDBusConnection::SessionBus, m_groupBusName);
        }
        if (!m_groupBus.isConnected()) {
            return false;
        }
        // A (re)connected bus invalidates the previous binding: the facts
        // source holds exactly the registering connection, so rebind the
        // object to the current one. The instance identity resets, which
        // the script treats as unknown (hide) until fresh facts arrive.
        // Unbind the stage's non-owning observer before its owner dies.
        m_stage.bindFacts(nullptr);
        m_groupDbusObject.reset();
        m_groupDbusAvailable = false;
    } else if (m_groupDbusAvailable && m_groupDbusObject != nullptr) {
        // Healthy and connected: never re-register while well.
        return true;
    }
    if (m_groupDbusObject == nullptr) {
        m_groupDbusObject = std::make_unique<GroupHighlightObject>(this, m_groupBus);
        // Seed the fresh source before registration/first call: the actual
        // rendered style triple, the current observed chord, and the
        // current invalidation witness. An unseeded source serves
        // available:false (no guessed defaults). The extracted handler
        // binds the same live facts object: it publishes the current
        // counter once, then namespaces the router to it.
        noteFactsStyle();
        noteFactsChord();
        if (auto *seeded = static_cast<GroupHighlightObject *>(m_groupDbusObject.get())) {
            m_stage.bindFacts(seeded->facts());
        }
    }
    bool serviceOk = false;
    bool objectOk = false;
    if (ensureDbusEndpointOn(m_groupBus, QStringLiteral("com.omnitiler.ActiveBorder"),
            QStringLiteral("/com/omnitiler/ActiveBorder"), m_groupDbusObject.get(), &serviceOk, &objectOk)) {
        m_groupDbusAvailable = true;
        // Transition diagnostic only: initial success or recovery once.
        // Never affects gate, visibility, or repaint decisions.
        emitActiveBorderEndpoint();
        return true;
    }
    if (!m_groupEndpointFailedLogged) {
        m_groupEndpointFailedLogged = true;
        logActiveBorderDiag(QStringLiteral("omnitiler:active-border:endpoint stage=failed service=%1 object=%2")
                .arg(serviceOk ? 1 : 0)
                .arg(objectOk ? 1 : 0));
        emitActiveBorderEndpoint();
    }
    return false;
}

void ActiveWindowBorderEffect::ensureEndpointsRegistered()
{
    // Idempotent: never re-registers while healthy, never polls. Called from
    // construction plus the existing activation and reconfigure events.
    // The ActiveBorder endpoint registers on the effect-owned dedicated
    // connection (same bus, same service/path/interface/shape). The
    // Gesture endpoint registers beside the ActiveBorder object on the
    // dedicated connection (cross-connection held replies); a dropped
    // dedicated connection recovers even while an endpoint still reads
    // available: the bus check below re-enters the reconnect path.
    if (!m_groupDbusAvailable || !m_groupBus.isConnected()) {
        ensureGroupEndpointRegistered();
    }
    // Gesture lifecycle endpoint stays independent of the other outcomes,
    // so one failure never hides another service.
    if (!m_gestureDbusAvailable || !m_groupBus.isConnected()) {
        ensureGestureEndpointRegistered();
    }
    ensureGestureFence();
}

void ActiveWindowBorderEffect::emitActiveBorderVisible(bool visible, const char *reason, bool appletPopup)
{
    // Edge only: first evaluation plus visibility flips. Fixed scalars, no ledger.
    try {
        if (m_borderDiagEmitted && visible == m_borderDiagVisible) {
            return;
        }
        m_borderDiagEmitted = true;
        m_borderDiagVisible = visible;
        logActiveBorderDiag(QStringLiteral("omnitiler:active-border:visible vis=%1 reason=%2 appletPopup=%3")
                .arg(visible ? 1 : 0)
                .arg(QString::fromUtf8(reason))
                .arg(appletPopup ? 1 : 0));
    } catch (...) {
    }
}

void ActiveWindowBorderEffect::emitPresentationSetterDiag(const char *outcome)
{
    // Every SetPresentation receipt: outcome plus bounded scalars. Fixed
    // tokens and bits, no identities, payload, geometry, or revision.
    try {
        const int members = m_router.paint.underlayMembers.size() > 9999 ? 9999 : static_cast<int>(m_router.paint.underlayMembers.size());
        logActiveBorderDiag(QStringLiteral("omnitiler:presentation:setter outcome=%1 has=%2 bvis=%3 uvis=%4 pvis=%5 members=%6 anchor=%7 fmatch=%8 move=%9 elig=%10 ep=%11")
                .arg(QString::fromUtf8(outcome))
                .arg(m_router.paint.has ? 1 : 0)
                .arg((m_router.paint.has && m_router.paint.borderVisible) ? 1 : 0)
                .arg((m_router.paint.has && m_router.paint.underlayFound) ? 1 : 0)
                .arg((m_router.paint.has && m_router.paint.previewHas) ? 1 : 0)
                .arg(members)
                .arg(QString::fromUtf8(m_presentationAnchorDiag))
                .arg(foregroundMatchesNow() ? 1 : 0)
                .arg(groupMoveLiveNow() ? 1 : 0)
                .arg(isLiveEligibleNow() ? 1 : 0)
                .arg(m_groupDbusAvailable ? 1 : 0));
    } catch (...) {
    }
}

void ActiveWindowBorderEffect::syncPresentationTransitionDiag()
{
    m_presentationTransDiagAnchor = m_presentationAnchorDiag;
    m_presentationTransDiagVisible = m_groupVisible;
    m_presentationTransDiagEmitted = true;
}

void ActiveWindowBorderEffect::emitPresentationTransitionDiag()
{
    // Combined anchor/visibility line only on material change.
    try {
        const QString curAnchor = QString::fromUtf8(m_presentationAnchorDiag);
        const QString lastAnchor = QString::fromUtf8(m_presentationTransDiagAnchor);
        if (m_presentationTransDiagEmitted && lastAnchor == curAnchor && m_presentationTransDiagVisible == m_groupVisible) {
            return;
        }
        m_presentationTransDiagAnchor = m_presentationAnchorDiag;
        m_presentationTransDiagVisible = m_groupVisible;
        m_presentationTransDiagEmitted = true;
        const int members = m_router.paint.underlayMembers.size() > 9999 ? 9999 : static_cast<int>(m_router.paint.underlayMembers.size());
        logActiveBorderDiag(QStringLiteral("omnitiler:presentation:transition anchor=%1 members=%2 fmatch=%3 move=%4 elig=%5 ep=%6 vis=%7")
                .arg(curAnchor)
                .arg(members)
                .arg(foregroundMatchesNow() ? 1 : 0)
                .arg(groupMoveLiveNow() ? 1 : 0)
                .arg(isLiveEligibleNow() ? 1 : 0)
                .arg(m_groupDbusAvailable ? 1 : 0)
                .arg(m_groupVisible ? 1 : 0));
    } catch (...) {
    }
}

bool ActiveWindowBorderEffect::nativeMaximizedNow(EffectWindow *window) const
{
    if (window == nullptr) {
        return false;
    }
    return m_maximizedWindows.contains(window);
}

bool ActiveWindowBorderEffect::foregroundMatchesNow() const
{
    // Stale paints never render under a new focus: the live active
    // window's bare-UUID identity must equal the published foreground
    // token, and the token must be non-empty.
    if (!m_router.paint.has || m_router.paint.foreground.isEmpty()) {
        return false;
    }
    EffectWindow *active = effects->activeWindow();
    if (active == nullptr || active->isDeleted()) {
        return false;
    }
    const QByteArray activeId = active->internalId().toString(QUuid::WithoutBraces).toUtf8();
    return !activeId.isEmpty() && activeId == m_router.paint.foreground;
}

bool ActiveWindowBorderEffect::isLiveEligibleNow() const
{
    // Hide-only veto: a live active window that is not deleted, minimized,
    // fullscreen, hidden, maximized, or an applet popup. Core visibility
    // plus the foreground match decide; this only vetoes.
    EffectWindow *window = effects->activeWindow();
    if (window == nullptr) {
        return false;
    }
    if (window->isDeleted() || window->isMinimized() || window->isFullScreen() || window->isHidden()
        || m_maximizedWindows.contains(window) || window->isAppletPopup()) {
        return false;
    }
    return true;
}

Stage5HostView ActiveWindowBorderEffect::currentHostView(bool readWorkspace)
{
    // One injected host view for the extracted Stage 5 visibility
    // decision. Every field is a live read: endpoint, foreground match,
    // liveness, anchor, move, the live open gesture identity ("0" serial
    // names no open gesture), plus the border anchor authority (live
    // tracked/active identity, tracked output identity, quantized tracked
    // frame, live eligibility, live output scale). Geometry and identity
    // stay opaque strings/flags; no derivation happens here.
    Stage5HostView host;
    host.endpointAvailable = m_groupDbusAvailable;
    host.borderAlreadyVisible = readWorkspace && m_borderItem.isVisible();
    host.foregroundMatches = foregroundMatchesNow();
    host.liveEligible = isLiveEligibleNow();
    host.liveEligibleKnown = true;
    host.anchorOk = !m_groupAnchor.isNull() && m_groupAnchor->windowItem() != nullptr
        && !m_router.paint.underlayMembers.isEmpty();
    host.moveLive = groupMoveLiveNow();
    if (m_gestureSource != nullptr) {
        host.liveGestureInstance = m_gestureSource->instance();
        host.liveGestureSerial = m_gestureSource->openSerial();
    }
    if (effects->activeWindow() != nullptr && !effects->activeWindow()->isDeleted()) {
        try {
            host.liveActiveId =
                QString::fromUtf8(effects->activeWindow()->internalId().toString(QUuid::WithoutBraces).toUtf8());
        } catch (...) {
        }
    }
    if (m_trackedWindow != nullptr && !m_trackedWindow->isDeleted()) {
        try {
            host.trackedId =
                QString::fromUtf8(m_trackedWindow->internalId().toString(QUuid::WithoutBraces).toUtf8());
        } catch (...) {
        }
        const LiveTrackedFrame liveFrame = liveTrackedFrame(m_trackedWindow);
        host.trackedFrame = liveFrame.frame;
        host.trackedFrameKnown = liveFrame.known;
    }
    // Fresh live output for the border anchor facts (never the cached
    // subscription pointer above, which only feeds the scale/geometry
    // subscriptions): a frame event may be delivered before the
    // outputChanged retarget runs, and only the real current output proves
    // the arm/advance/draw output match. Unknown stays unknown (fail
    // closed, border hides).
    if (LogicalOutput *liveOutput = liveTrackedOutput(m_trackedWindow)) {
        try {
            host.outputId = liveOutput->name();
            const qreal scale = liveOutput->scale();
            if (std::isfinite(scale) && scale > 0.0) {
                host.outputScale = scale;
                host.outputScaleKnown = true;
            }
        } catch (...) {
        }
        if (readWorkspace) {
            EffectWindow *tracked = m_trackedWindow;
            if (tracked == effects->activeWindow() && host.liveEligible && tracked->windowItem()
                && tracked->windowItem()->isVisible() && !Workspace::self()->showingDesktop()) {
                // KWin 6.6 only has shared desktops; newer versions can
                // report the selected desktop for this exact output.
                const auto currentOnOutput = []<typename Handler>(Handler *handler, LogicalOutput *output) {
                    if constexpr (requires { handler->currentDesktop(output); }) {
                        return handler->currentDesktop(output);
                    } else {
                        return handler->currentDesktop();
                    }
                };
                if (auto *desktop = currentOnOutput(effects, liveOutput);
                    desktop && !desktop->id().isEmpty() && tracked->isOnDesktop(desktop)) {
                    BorderWorkspaceFacts workspace{tracked, liveOutput, desktop->id(), {}};
                    const auto nativeHome = tracked->desktops();
                    workspace.home.reserve(nativeHome.size());
                    for (auto *member : nativeHome) {
                        if (!member || member->id().isEmpty()) {
                            return host;
                        }
                        workspace.home.append(member->id());
                    }
                    host.borderWorkspace = std::move(workspace);
                }
            }
        }
    }
    return host;
}

void ActiveWindowBorderEffect::applyStageRefresh(const Stage5Refresh &refresh)
{
    // Applies one extracted refresh set in the fixed production order
    // (anchor, border, underlay, preview). Final item states commute, so
    // the order carries no policy; invalidation routes flag every surface.
    // KWin item setters schedule old/new damage only for a real change.
    if (refresh.anchor) {
        updateGroupAnchorAndGeometry();
    }
    if (refresh.border) {
        updateBorder();
    }
    if (refresh.underlay) {
        updateGroupVisibility();
    }
    if (refresh.preview) {
        updateDragPreview();
    }
}

void ActiveWindowBorderEffect::updateBorder()
{
    if (!m_isOpenGL) {
        return;
    }

    // Pure renderer: the held accepted border shape paints only on the
    // decided gate from one injected host view (live foreground match,
    // known eligibility, current anchor chain, complete held descriptor,
    // exact live tracked/active identity, matching live output
    // identity/scale, valid live geometry). The geometry resolves once
    // from the live tracked frame plus the held outsets and width
    // verbatim (no config, no second scale): outer is the live frame
    // expanded by each outset, inner is outer inset by the held width, and
    // the ring replays the held width and radius, so capture-vs-live
    // config drift cannot move the drawn edge. Only item-space translation
    // (scene to anchor-local) happens here.
    EffectWindow *window = effects->activeWindow();
    const bool foregroundMatches = foregroundMatchesNow();
    const bool nativeMaximized = window ? m_maximizedWindows.contains(window) : false;
    const bool fullScreen = window ? window->isFullScreen() : false;
    const bool appletPopup = window ? window->isAppletPopup() : false;
    const Stage5HostView host = currentHostView();
    const Stage5Visibility visibility = m_stage.decide(host);
    const bool hasPaint = m_router.paint.has && m_router.paint.borderVisible && m_groupDbusAvailable;
    QRect outer;
    QRect inner;
    const bool geometryOk = hasPaint && m_router.paint.borderHasOutsets && m_router.paint.borderHasWidth
        && host.trackedFrameKnown
        && KWin::borderGeometryFromLiveFrame(host.trackedFrame, m_router.paint.borderOutsetLeft,
            m_router.paint.borderOutsetTop, m_router.paint.borderOutsetRight, m_router.paint.borderOutsetBottom,
            m_router.paint.borderWidth, &outer, &inner);
    const bool visible = visibility.border && geometryOk;
    // Transition diagnostic only: first evaluation plus visibility flips.
    // Never affects the border or scene-item application below.
    emitActiveBorderVisible(visible,
        activeBorderDiagReason(hasPaint, foregroundMatches, window != nullptr, window ? window->isDeleted() : false,
            window ? window->isMinimized() : false, fullScreen, nativeMaximized, appletPopup, m_groupDbusAvailable),
        appletPopup);
    RectF itemInnerRect;
    if (visible) {
        // Item-local anchoring translation only: the resolved inner rect
        // (scene space, KWin logical pixels) maps into the tracked window
        // item. This is a space translation, not a geometric outset: no
        // gap, width, DPI, or device scaling is applied here. The outline
        // replays the held width and radius, so the drawn outer edge
        // equals the resolved outer rect exactly. Decided visible above
        // implies the held descriptor is complete and the live geometry
        // resolved.
        const QRectF innerRect(static_cast<qreal>(inner.x()), static_cast<qreal>(inner.y()),
            static_cast<qreal>(inner.width()), static_cast<qreal>(inner.height()));
        itemInnerRect = window ? window->windowItem()->mapFromScene(innerRect) : RectF();
    }
    // KWin scene items schedule old/new damage from their setters; an
    // unchanged visible/outline/inner state is a no-op and must not force a
    // full-window repaint here. The accent lookup stays lazy while hidden.
    presentationApplyBorderRing(m_borderItem, visible, itemInnerRect, [this] {
        return ringOutlineForWidth(static_cast<double>(m_router.paint.borderWidth),
            m_router.paint.borderRadius, borderThemeAccent());
    });
}

void ActiveWindowBorderEffect::applyPresentation(const QString &payload)
{
    // Unavailable endpoint never displays: fail closed.
    if (!m_groupDbusAvailable) {
        // Unavailable endpoint never displays: hide display-only (fail
        // closed) while retaining order/invalidation evidence, so a later
        // stream does not resurrect through a reset fence.
        hidePresentation();
        emitPresentationSetterDiag("endpoint-unavailable");
        syncPresentationTransitionDiag();
        return;
    }
    // The exact live open native gesture identity at the endpoint plus the
    // live border anchor facts for the same endpoint path: a proven
    // preview arms only when its producer matches it, and the border chain
    // arms only with exact current coverage plus exact live anchor
    // authority. The extracted handler re-seeds the order-independent
    // latest witness from effect authority first, so no arriving paint can
    // establish it.
    QString liveGestureInstance;
    QString liveGestureSerial = QStringLiteral("0");
    if (m_gestureSource != nullptr) {
        liveGestureInstance = m_gestureSource->instance();
        liveGestureSerial = m_gestureSource->openSerial();
    }
    const PresentationStage5::EndpointResult result =
        m_stage.applyEndpoint(payload, liveGestureInstance, liveGestureSerial, currentHostView(true));
    if (result.apply == PresentationApply::StaleIgnored) {
        // Older revision, no live source, or coverage that is not exactly
        // the live source plus counter: ignored without touching the newer
        // held display.
        emitPresentationSetterDiag("stale");
        syncPresentationTransitionDiag();
        return;
    }
    // Leave m_groupAnchor for updateGroupAnchorAndGeometry so the old
    // anchor disconnects its frame remap; the update nulls it when no
    // paint stays. Accepted and malformed share the full refresh; the item
    // setters apply old/new damage only for surfaces that actually change.
    applyStageRefresh(result.refresh);
    if (result.apply == PresentationApply::Malformed) {
        // A stale wire version (a v1 producer against the strict v2
        // endpoint) hides quietly: no repetitive malformed diagnostic for
        // the version mismatch itself.
        if (!KWin::presentationPayloadVersionMismatch(payload)) {
            emitPresentationSetterDiag("malformed");
        }
    } else {
        emitPresentationSetterDiag("accepted");
    }
    syncPresentationTransitionDiag();
}

void ActiveWindowBorderEffect::clearPresentation()
{
    // The held paint resets (generation rotation, unbind, stop, or an
    // explicit effect-instance stream replacement). The extracted handler
    // owns the reset; the live source truth is NOT forgotten and is
    // re-seeded from effect authority at the next endpoint dispatch, so no
    // arriving paint can establish it.
    const Stage5Refresh refresh = m_stage.resetStream();
    // Leave m_groupAnchor for updateGroupAnchorAndGeometry so the old anchor
    // disconnects its frame remap; the update nulls it. Item setters damage
    // exactly the surfaces that change.
    applyStageRefresh(refresh);
    if (refresh.repaint && m_isOpenGL) {
        emitPresentationTransitionDiag();
    }
}

void ActiveWindowBorderEffect::hidePresentation()
{
    // Display-only hide (focus activation is native-side; this serves the
    // subscriber's error/watchdog/unknown path): clears the visible paint
    // while retaining the ordering fence, the causal witness, and the
    // geometry floors, so a stale retransmit still cannot resurrect.
    // Stream replacement still uses the resetting clear above.
    const Stage5Refresh refresh = m_stage.hideForEndpointLoss();
    applyStageRefresh(refresh);
    if (refresh.repaint && m_isOpenGL) {
        emitPresentationTransitionDiag();
    }
}

QString ActiveWindowBorderEffect::presentationStatus() const
{
    return QStringLiteral("v=1;has=%1;bvis=%2;uvis=%3;pvis=%4;ep=%5;gl=%6;vis=%7")
        .arg(m_router.paint.has ? 1 : 0)
        .arg((m_router.paint.has && m_router.paint.borderVisible) ? 1 : 0)
        .arg((m_router.paint.has && m_router.paint.underlayFound) ? 1 : 0)
        .arg((m_router.paint.has && m_router.paint.previewHas) ? 1 : 0)
        .arg(m_groupDbusAvailable ? 1 : 0)
        .arg(m_isOpenGL ? 1 : 0)
        .arg(m_groupVisible ? 1 : 0);
}

void ActiveWindowBorderEffect::onMouseChanged(const QPointF &pos, const QPointF &oldPos, Qt::MouseButtons buttons, Qt::MouseButtons oldButtons,
    Qt::KeyboardModifiers modifiers, Qt::KeyboardModifiers oldModifiers)
{
    Q_UNUSED(pos);
    Q_UNUSED(oldPos);
    Q_UNUSED(buttons);
    Q_UNUSED(oldButtons);
    Q_UNUSED(oldModifiers);
    // Movement-only chord observation (Meta/Win plus Shift held; mouse
    // buttons and extra modifiers do not change it). The first observation
    // establishes chordKnown; only a material observation may publish
    // facts, re-evaluate Stage 5, or touch scene items. Unchanged motion
    // returns here before any of that work.
    const PresentationChordObservation observation =
        presentationObserveChord(m_firstMouseSeen, m_chordHeld, modifiers);
    if (!observation.changed) {
        return;
    }
    m_firstMouseSeen = true;
    m_chordHeld = observation.held;
    // A chord level/known flip is a published fact change: push the
    // observed level into the versioned script facts so a held waiter
    // completes with the fresh snapshot instead of holding stale identity.
    noteFactsChord();
    updateGroupVisibility();
    emitPresentationTransitionDiag();
}

// Versioned raw presentation facts for the script route (Stage 3 ingress,
// read-only): pushes the observed chord level and the actual style
// configuration into the held facts source on the well-known object. The
// source bumps its revision only on material change; the script fences
// snapshots on (instance, rev).
void ActiveWindowBorderEffect::noteFactsChord()
{
    if (auto *dbusObject = static_cast<GroupHighlightObject *>(m_groupDbusObject.get())) {
        if (PresentationFactsSource *facts = dbusObject->facts()) {
            facts->noteChord(m_chordHeld, m_firstMouseSeen);
        }
    }
}

void ActiveWindowBorderEffect::noteFactsInvalidation()
{
    // Explicit publish of the current counter: the extracted handler owns
    // the bound facts source, so this stays a thin delegation. Called at
    // the seed bind and after every counter bump.
    m_stage.publishInvalidation();
}

QString ActiveWindowBorderEffect::factsInstance() const
{
    return m_stage.factsInstance();
}

void ActiveWindowBorderEffect::noteFactsStyle()
{
    if (auto *dbusObject = static_cast<GroupHighlightObject *>(m_groupDbusObject.get())) {
        if (PresentationFactsSource *facts = dbusObject->facts()) {
            facts->noteStyle(ActiveBorderConfig::borderGap(), ActiveBorderConfig::borderWidth(),
                ActiveBorderConfig::groupUnderlayExtension(), ActiveBorderConfig::borderRadius(),
                ActiveBorderConfig::borderEnabled(), ActiveBorderConfig::underlayEnabled());
        }
    }
}

void ActiveWindowBorderEffect::updateGroupVisibility()
{
    if (!m_isOpenGL) {
        return;
    }
    // Pure renderer: the held accepted underlay Found paints only on a live
    // foreground match, a fresh (geometry-clean) paint, held coverage
    // equal to the actual latest witness, plus the hide-only vetoes. The
    // core Found already encodes the trigger (chord or matching move);
    // native code performs no trigger, eligibility, or geometry
    // derivation. A missing anchor (no live member window) keeps the
    // underlay hidden. The underlay depends on ALL held members, not just
    // the anchor: any member frame change dirties it via
    // onGroupMemberFrameChanged. The gate itself is decided by the
    // extracted Stage 5 handler; only the item application stays here.
    const bool show = m_stage.decide(currentHostView()).underlay;
    m_groupVisible = show;
    // Item visibility changes damage the old/new underlay bounds; an
    // unchanged state is a no-op and never forces a full-window repaint.
    m_groupItem.setVisible(show);
}

void ActiveWindowBorderEffect::updateDragPreview()
{
    if (!m_isOpenGL) {
        return;
    }
    // Pure renderer: the held accepted preview rect paints only with a
    // proven producer matching the live open native gesture, live
    // interactive-move liveness, held coverage equal to the actual latest
    // witness, and the endpoint gate. The published `win`
    // is the insertion neighbor, never the mover, so no identity match is
    // performed against it: the producer match plus the subscriber's
    // generation/request/coverage fencing (and the Finish-time liveness
    // drop above) keep stale previews from ever showing. The gate itself
    // is decided by the extracted Stage 5 handler; only the item
    // application stays here.
    const bool show = m_stage.decide(currentHostView()).preview;
    if (show != m_dragPreviewVisible) {
        m_dragPreviewVisible = show;
        if (show) {
            // Consumed verbatim in overlay (scene) space: KWin logical
            // pixels, no outset or scaling.
            m_dragPreviewRect = m_router.paint.previewRect;
            m_dragPreviewItem.setPosition(
                QPointF(static_cast<qreal>(m_dragPreviewRect.x()), static_cast<qreal>(m_dragPreviewRect.y())));
            m_dragPreviewItem.setSize(
                QSizeF(static_cast<qreal>(m_dragPreviewRect.width()), static_cast<qreal>(m_dragPreviewRect.height())));
        }
        // Item visibility changes damage the old/new preview bounds; no
        // full-window repaint is requested.
        m_dragPreviewItem.setVisible(show);
    } else {
        if (show) {
            // Visible-to-visible replacement: the accepted preview rect
            // may advance while shown (motion-superseded continuity
            // delivers newer completed previews for the same gesture, and
            // covering captures replace older ones). Consume the new rect
            // verbatim instead of pinning the first one; position/size
            // changes damage the old and new bounds in the overlay item.
            if (advanceDragPreviewRect(m_dragPreviewRect, m_router.paint.previewRect)) {
                m_dragPreviewItem.setPosition(
                    QPointF(static_cast<qreal>(m_dragPreviewRect.x()), static_cast<qreal>(m_dragPreviewRect.y())));
                m_dragPreviewItem.setSize(
                    QSizeF(static_cast<qreal>(m_dragPreviewRect.width()), static_cast<qreal>(m_dragPreviewRect.height())));
            }
            m_dragPreviewItem.setVisible(show);
        } else {
            m_dragPreviewItem.setVisible(false);
        }
        m_dragPreviewVisible = show;
    }
}

void ActiveWindowBorderEffect::updateDragPreviewFill()
{
    QImage previewImage(1, 1, QImage::Format_ARGB32);
    previewImage.fill(ActiveBorderConfig::dragPreviewColor());
    m_dragPreviewItem.setImage(previewImage);
}

KWIN_EFFECT_FACTORY(ActiveWindowBorderEffect, "metadata.json")

} // namespace KWin

#include "activewindowborder.moc"
