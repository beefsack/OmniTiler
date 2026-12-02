#pragma once

// Shared native-effect logic (Stage 5): the versioned raw presentation
// facts helpers for the KWin script route (Stage 3 ingress, read-only, no
// policy) plus the native ring color selector (theme/override predicate
// with the alpha gate) remain here. Geometry, eligibility, and visibility
// derivation are deleted: the effect renders accepted core shapes verbatim
// (see presentation_consumer.h), native styling stays in the effect, and
// trigger state (chord/move) is observed natively without a shared
// predicate.

#include <QColor>
#include <QRectF>
#include <QString>
#include <QtCore/qnamespace.h>

#include <cstdint>
#include <optional>

namespace KWin
{

// Versioned raw presentation facts for the KWin script route (Stage 3
// ingress, read-only, no policy) plus the Stage 5 causal invalidation
// witness: the facts the script cannot observe itself (native modifier
// chord level, the six native Appearance values the effect renders with,
// and the effect-owned monotonic invalidation counter) plus effect
// instance/revision identity for stale-snapshot fencing.
// The script holds one WaitPresentationFacts call per adapter generation;
// the effect completes it immediately when the known identity mismatches
// and otherwise holds it until a fact changes or the bounded lease
// expires. Wire JSON (v:1):
// {"v":1,"instance":"<uuid>","rev":"<n>","invalidation":"<n>","chord":0/1,
//  "chordKnown":0/1,"gap":<f64>,"width":<f64>,"extension":<f64>,
//  "radius":<f64>,"borderEnabled":0/1,"underlayEnabled":0/1,
//  "changed":0/1,"superseded":0/1,"available":0/1}
// Doubles ride full round-trip precision; the adapter clamps to its own
// style bound. The extension sentinel (< 0) resolves adapter-side. The
// appearance lanes are additive on v:1: a reader that predates them
// ignores them, while this script treats a partial appearance as
// malformed and the whole facts reply as unknown.
// `invalidation` is the effect-owned monotonic native-invalidation
// counter (decimal u64, same instance namespace): the effect advances it
// on geometry, activation/focus, and gesture boundaries. The broker
// records each capture's covered value and rendering requires covering
// the latest; never compared across instances, never inferred from
// timing, geometry, or age.
struct PresentationFactsSnapshot
{
    QString instance;
    quint64 rev = 0;
    quint64 invalidation = 0;
    bool chord = false;
    bool chordKnown = false;
    double gap = 0.0;
    double width = 0.0;
    double extension = 0.0;
    double radius = 0.0;
    bool borderEnabled = false;
    bool underlayEnabled = false;
    bool changed = false;
    // Explicit supersession lane: a newer Wait replaces a pending older one.
    // The replaced waiter completes unchanged with superseded set, so the
    // script stands down to its host deadline instead of ping-ponging an
    // immediate re-arm against the replacement.
    bool superseded = false;
    // Explicit availability lane: the destructor completes a pending waiter
    // with available cleared, so the script hides immediately on endpoint
    // unload instead of holding a stale snapshot through its lease.
    bool available = true;
};

inline QString presentationFactsJson(const PresentationFactsSnapshot &facts)
{
    return QStringLiteral("{\"v\":1,\"instance\":\"%1\",\"rev\":\"%2\",\"invalidation\":\"%3\",\"chord\":%4,\"chordKnown\":%5,\"gap\":%6,\"width\":%7,\"extension\":%8,\"radius\":%9,\"borderEnabled\":%10,\"underlayEnabled\":%11,\"changed\":%12,\"superseded\":%13,\"available\":%14}")
        .arg(facts.instance)
        .arg(QString::number(facts.rev))
        .arg(QString::number(facts.invalidation))
        .arg(facts.chord ? 1 : 0)
        .arg(facts.chordKnown ? 1 : 0)
        .arg(QString::number(facts.gap, 'g', 17))
        .arg(QString::number(facts.width, 'g', 17))
        .arg(QString::number(facts.extension, 'g', 17))
        .arg(QString::number(facts.radius, 'g', 17))
        .arg(facts.borderEnabled ? 1 : 0)
        .arg(facts.underlayEnabled ? 1 : 0)
        .arg(facts.changed ? 1 : 0)
        .arg(facts.superseded ? 1 : 0)
        .arg(facts.available ? 1 : 0);
}

// True when the script-known identity no longer matches the live facts:
// a new effect instance, or a newer revision. Either case completes a held
// waiter immediately with the fresh snapshot (changed:1) instead of
// holding a stale identity through the lease.
inline bool presentationFactsStale(
    const QString &knownInstance, const QString &knownRev, const QString &instance, quint64 rev)
{
    return knownInstance != instance || knownRev != QString::number(rev);
}

// Bounded waiter lease, milliseconds: the script asks ~20 s (the service
// wake lease scale); the effect clamps below to 1 s (never a hot loop)
// and above to 60 s (a wedged waiter still recycles inside the script
// host deadline).
inline int presentationFactsLeaseMs(int requestedMs)
{
    if (requestedMs < 1000) {
        return 1000;
    }
    if (requestedMs > 60000) {
        return 60000;
    }
    return requestedMs;
}

// Native styling independence (Stage 5): the active ring keeps its own
// border color/theme tokens (default: live system accent). An explicit
// override on either side never touches the underlay or drop-preview
// colors. The alpha gate matches the retired shared predicate: a theme
// color is used only when theming is requested, the theme color is valid,
// and its quantized alpha is positive.
inline QColor presentationBorderColor(const QColor &themeColor, const QColor &fallbackColor, bool useThemeColor)
{
    // Preserve Qt's quantized alpha and original QColor representation.
    const bool themeValid = themeColor.isValid();
    const int themeAlpha = themeValid ? themeColor.alpha() : 0;
    if (useThemeColor && themeValid && themeAlpha > 0) {
        return themeColor;
    }
    return fallbackColor;
}

// Native motion hot path (KWin-free): the chord is Meta+Shift held,
// independent of mouse buttons and every extra modifier. The first
// observation establishes chordKnown and is always material; a later
// observation is material only when the held level flips. Callers use
// `changed` to stop unchanged motion before any host-view or Stage 5
// evaluation (and therefore before any scene-item update).
inline bool presentationChordHeld(Qt::KeyboardModifiers modifiers)
{
    return modifiers.testFlag(Qt::MetaModifier) && modifiers.testFlag(Qt::ShiftModifier);
}

struct PresentationChordObservation
{
    bool held = false;
    bool changed = false;
};

inline PresentationChordObservation presentationObserveChord(
    bool known, bool previousHeld, Qt::KeyboardModifiers modifiers)
{
    const bool held = presentationChordHeld(modifiers);
    // Unchanged motion returns here: one material observation (first
    // known, or a held-level flip) is what may publish facts and
    // re-evaluate the rendered state.
    return {held, !known || previousHeld != held};
}

// Cached KDE accent for the native ring. Read only on a cache miss; even
// an invalid QColor (unsupported selection set) stays cached.
class PresentationAccentCache
{
public:
    template<typename Reader>
    QColor resolve(Reader &&reader)
    {
        if (!m_color.has_value()) {
            m_color = reader();
        }
        return *m_color;
    }

    bool onGlobalSettingsChanged(int type)
    {
        // Plasma Workspace kcms/kcms-common_p.h: GlobalChangeType::PaletteChanged.
        constexpr int paletteChanged = 0;
        if (type != paletteChanged) {
            return false;
        }
        m_color.reset();
        return true;
    }

    bool valid() const
    {
        return m_color.has_value();
    }

private:
    std::optional<QColor> m_color;
};

// Production ring application through the KWin scene-item setter contract:
// OutlinedBorderItem's setters compare state and schedule old/new damage
// only on a real change. This helper performs no repaint request of its
// own and leaves the outline/inner untouched while hidden. The generic item
// type keeps the pure test able to record the same contract offline.
template<typename BorderItem, typename InnerRect, typename OutlineFactory>
inline void presentationApplyBorderRing(BorderItem &item, bool visible, const InnerRect &innerRect, OutlineFactory &&outline)
{
    if (visible) {
        item.setOutline(outline());
        item.setInnerRect(innerRect);
    }
    item.setVisible(visible);
}

} // namespace KWin
