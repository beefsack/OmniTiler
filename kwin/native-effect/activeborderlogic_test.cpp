// Versioned presentation-facts helpers offline test (Qt only, no KWin
// scene, no session bus, no Rust staticlib): the Stage 3 ingress wire
// shape the KWin script route parses. Geometry/eligibility derivation is
// deleted in Stage 5; the renderer contract is pinned by
// presentationconsumer_test.cpp instead.

#include "activeborderlogic.h"
#include "presentation_consumer.h"

#include <QString>

#include <cstdint>
#include <cstdio>
#include <cstdlib>

namespace
{

int failures = 0;

void check(bool condition, const char *expression, const char *file, int line)
{
    if (!condition) {
        std::fprintf(stderr, "FAIL: %s (%s:%d)\n", expression, file, line);
        ++failures;
    }
}

#define CHECK(expression) check(expression, #expression, __FILE__, __LINE__)

void presentationFactsJsonIsVersionedAndComplete()
{
    // Exact wire shape the KWin script route parses (v:1, opaque instance
    // and rev, causal invalidation witness, 0/1 chord lanes,
    // full-precision doubles, changed lane).
    KWin::PresentationFactsSnapshot facts;
    facts.instance = QStringLiteral("instance-1");
    facts.rev = 7;
    facts.invalidation = 9;
    facts.chord = true;
    facts.chordKnown = true;
    facts.gap = 0.0;
    facts.width = 3.5;
    facts.extension = -1.0;
    facts.radius = 6.0;
    facts.borderEnabled = true;
    facts.underlayEnabled = false;
    facts.changed = true;
    CHECK(KWin::presentationFactsJson(facts) == QStringLiteral("{\"v\":1,\"instance\":\"instance-1\",\"rev\":\"7\",\"invalidation\":\"9\",\"chord\":1,\"chordKnown\":1,\"gap\":0,\"width\":3.5,\"extension\":-1,\"radius\":6,\"borderEnabled\":1,\"underlayEnabled\":0,\"changed\":1,\"superseded\":0,\"available\":1}"));
}

void presentationFactsStaleDetectsInstanceAndRevision()
{
    CHECK(KWin::presentationFactsStale(QStringLiteral(""), QStringLiteral(""), QStringLiteral("instance-1"), 0));
    CHECK(KWin::presentationFactsStale(QStringLiteral("instance-1"), QStringLiteral(""), QStringLiteral("instance-1"), 0));
    CHECK(KWin::presentationFactsStale(QStringLiteral("instance-1"), QStringLiteral("0"), QStringLiteral("instance-2"), 0));
    CHECK(KWin::presentationFactsStale(QStringLiteral("instance-1"), QStringLiteral("0"), QStringLiteral("instance-1"), 1));
    CHECK(!KWin::presentationFactsStale(QStringLiteral("instance-1"), QStringLiteral("1"), QStringLiteral("instance-1"), 1));
}

void presentationFactsLeaseIsBounded()
{
    CHECK(KWin::presentationFactsLeaseMs(0) == 1000);
    CHECK(KWin::presentationFactsLeaseMs(500) == 1000);
    CHECK(KWin::presentationFactsLeaseMs(20000) == 20000);
    CHECK(KWin::presentationFactsLeaseMs(60000) == 60000);
    CHECK(KWin::presentationFactsLeaseMs(120000) == 60000);
}

void presentationBorderColorPrefersValidNontransparentThemeOnlyWhenRequested()
{
    // Exact predicate the native ring artwork calls: a valid nontransparent
    // theme color wins only when theming is requested, including barely
    // visible (alpha 1) tints. Disabled, invalid, and fully transparent
    // themes fall back verbatim; an invalid fallback rides through (the
    // caller owns it), never a guessed color.
    const QColor theme(42, 130, 218, 255);
    const QColor fallback(255, 0, 0, 255);
    CHECK(KWin::presentationBorderColor(theme, fallback, true) == theme);
    CHECK(KWin::presentationBorderColor(theme, fallback, false) == fallback);
    CHECK(KWin::presentationBorderColor(QColor(), fallback, true) == fallback);
    CHECK(KWin::presentationBorderColor(QColor(), fallback, false) == fallback);
    const QColor faint(42, 130, 218, 1);
    CHECK(faint.isValid());
    CHECK(KWin::presentationBorderColor(faint, fallback, true) == faint);
    const QColor transparent(42, 130, 218, 0);
    CHECK(transparent.isValid());
    CHECK(KWin::presentationBorderColor(transparent, fallback, true) == fallback);
    CHECK(!KWin::presentationBorderColor(theme, QColor(), false).isValid());
}

void presentationChordUsesMetaShiftOnlyAndStopsUnchangedMotion()
{
    // Motion hot path: Meta+Shift held decides the chord; mouse buttons are
    // not part of the predicate and extra modifiers do not change it. The
    // first observation is always material because it establishes
    // chordKnown, even when the chord is not held. Later unchanged
    // observations must not re-evaluate Stage 5 or touch scene items.
    const Qt::KeyboardModifiers chord = Qt::MetaModifier | Qt::ShiftModifier;
    CHECK(KWin::presentationChordHeld(chord));
    CHECK(KWin::presentationChordHeld(chord | Qt::AltModifier | Qt::ControlModifier));
    CHECK(!KWin::presentationChordHeld(Qt::MetaModifier));
    CHECK(!KWin::presentationChordHeld(Qt::ShiftModifier));
    CHECK(!KWin::presentationChordHeld(Qt::NoModifier));

    const KWin::PresentationChordObservation first = KWin::presentationObserveChord(false, false, chord);
    CHECK(first.held);
    CHECK(first.changed);

    const KWin::PresentationChordObservation firstClear =
        KWin::presentationObserveChord(false, false, Qt::NoModifier);
    CHECK(!firstClear.held);
    CHECK(firstClear.changed);

    const KWin::PresentationChordObservation unchanged =
        KWin::presentationObserveChord(true, true, chord | Qt::AltModifier | Qt::ControlModifier);
    CHECK(unchanged.held);
    CHECK(!unchanged.changed);

    const KWin::PresentationChordObservation unchangedClear =
        KWin::presentationObserveChord(true, false, Qt::NoModifier);
    CHECK(!unchangedClear.held);
    CHECK(!unchangedClear.changed);

    const KWin::PresentationChordObservation released =
        KWin::presentationObserveChord(true, true, Qt::MetaModifier);
    CHECK(!released.held);
    CHECK(released.changed);
}

void presentationAccentCacheReusesUntilPaletteChanges()
{
    // The Plasma Colors KCM's PaletteChanged notification makes a fresh
    // selection colour available. Other notifications keep the cached
    // value; an explicit colour override still wins.
    KWin::PresentationAccentCache cache;
    const QColor first(0, 90, 200, 255);
    const QColor second(220, 40, 10, 255);
    const QColor fallback(255, 0, 0, 255);
    int reads = 0;
    const auto reader = [&]() {
        ++reads;
        return reads == 1 ? first : second;
    };
    CHECK(cache.resolve(reader) == first);
    CHECK(reads == 1);
    CHECK(cache.valid());
    CHECK(cache.resolve(reader) == first);
    CHECK(reads == 1);
    CHECK(cache.resolve(reader) == first);
    CHECK(reads == 1);

    CHECK(!cache.onGlobalSettingsChanged(1)); // FontChanged
    CHECK(cache.resolve(reader) == first);
    CHECK(reads == 1);
    CHECK(cache.onGlobalSettingsChanged(0)); // PaletteChanged
    CHECK(!cache.valid());
    CHECK(cache.resolve(reader) == second);
    CHECK(reads == 2);
    CHECK(KWin::presentationBorderColor(cache.resolve(reader), fallback, true) == second);
    CHECK(KWin::presentationBorderColor(cache.resolve(reader), fallback, false) == fallback);

    KWin::PresentationAccentCache unsupported;
    CHECK(!unsupported.valid());
    CHECK(!unsupported.resolve([] {
        return QColor();
    }).isValid());
    CHECK(unsupported.valid());
    CHECK(!unsupported.resolve([] {
        return QColor(Qt::red);
    }).isValid());
}

struct RecordingBorderOutline
{
    double width = 0.0;
    QColor color;
    double radius = 0.0;

    bool operator==(const RecordingBorderOutline &) const = default;
};

// Strict recording item with the native scene-item setter contract: equal
// state is a no-op, a real change schedules exactly one old/new damage.
struct RecordingBorderItem
{
    RecordingBorderOutline outline;
    QRectF innerRect;
    bool visible = false;
    int outlineChanges = 0;
    int innerChanges = 0;
    int visibilityChanges = 0;
    int damageEvents = 0;

    void setOutline(const RecordingBorderOutline &next)
    {
        if (outline == next) {
            return;
        }
        outline = next;
        ++outlineChanges;
        ++damageEvents;
    }

    void setInnerRect(const QRectF &next)
    {
        if (innerRect == next) {
            return;
        }
        innerRect = next;
        ++innerChanges;
        ++damageEvents;
    }

    void setVisible(bool next)
    {
        if (visible == next) {
            return;
        }
        visible = next;
        ++visibilityChanges;
        ++damageEvents;
    }
};

void presentationBorderApplicationUsesItemSettersAndSkipsUnchanged()
{
    // The production updateBorder path applies ring state only through
    // presentationApplyBorderRing, whose item setters are the KWin scene
    // contract pinned in Item::setPosition/setSize/setVisible and
    // OutlinedBorderItem::setOutline. Unchanged visible/outline/inner
    // applications leave the item untouched; real changes damage once.
    // The effect issues no full-window repaint of its own (static check).
    RecordingBorderItem item;
    int outlineBuilds = 0;
    const auto apply = [&](bool visible, const QColor &accent, const QRectF &innerRect) {
        KWin::presentationApplyBorderRing(item, visible, innerRect, [&] {
            ++outlineBuilds;
            return RecordingBorderOutline{3.0, accent, 6.0};
        });
    };
    const QRectF inner(10, 20, 100, 80);
    const QColor accentA(0, 200, 100, 255);
    const QColor accentB(200, 0, 100, 255);

    apply(true, accentA, inner);
    CHECK(item.visible);
    CHECK(item.outline.color == accentA);
    CHECK(item.innerRect == inner);
    CHECK(item.outlineChanges == 1);
    CHECK(item.innerChanges == 1);
    CHECK(item.visibilityChanges == 1);
    CHECK(item.damageEvents == 3);
    CHECK(outlineBuilds == 1);

    apply(true, accentA, inner);
    CHECK(item.damageEvents == 3);
    CHECK(item.outlineChanges == 1);
    CHECK(item.innerChanges == 1);
    CHECK(item.visibilityChanges == 1);

    apply(true, accentB, inner);
    CHECK(item.outline.color == accentB);
    CHECK(item.damageEvents == 4);
    CHECK(item.outlineChanges == 2);

    apply(true, accentB, QRectF(11, 20, 100, 80));
    CHECK(item.damageEvents == 5);
    CHECK(item.innerChanges == 2);

    apply(false, accentB, QRectF(11, 20, 100, 80));
    CHECK(!item.visible);
    CHECK(item.damageEvents == 6);
    CHECK(item.visibilityChanges == 2);

    const int hiddenBuilds = outlineBuilds;
    apply(false, accentB, QRectF(11, 20, 100, 80));
    CHECK(item.damageEvents == 6);
    CHECK(outlineBuilds == hiddenBuilds);
}

} // namespace

int main()
{
    presentationFactsJsonIsVersionedAndComplete();
    presentationFactsStaleDetectsInstanceAndRevision();
    presentationFactsLeaseIsBounded();
    presentationBorderColorPrefersValidNontransparentThemeOnlyWhenRequested();
    presentationChordUsesMetaShiftOnlyAndStopsUnchangedMotion();
    presentationAccentCacheReusesUntilPaletteChanges();
    presentationBorderApplicationUsesItemSettersAndSkipsUnchanged();

    if (failures != 0) {
        std::fprintf(stderr, "%d check(s) failed\n", failures);
        return EXIT_FAILURE;
    }
    std::printf("all checks passed\n");
    return EXIT_SUCCESS;
}
