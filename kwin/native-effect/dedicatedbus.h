#pragma once

// Dedicated-bus endpoint orchestration (Qt-only, no KWin headers): the
// exact production ensure order for the effect-owned dedicated D-Bus
// connection and its two endpoint bindings on it, factored so the offline
// gesture-facts transport test drives it directly over a private bus. The
// effect owns the flags and the endpoint objects; this seam owns only the
// reconnect decision.
//
// A dropped dedicated connection loses every service/object registration
// the daemon held for it, so a successful reconnect invalidates BOTH
// endpoint bindings: both availability flags clear and both reset hooks
// run, whichever endpoint happens to reconnect first. Clearing only the
// reconnecting endpoint would leave the other endpoint's flag set while
// its source stays bound to the dead connection (permanently unreachable
// until effect reload); resetting both makes the second ensure below
// re-register instead of trusting the stale flag. The reset hooks destroy
// the old bindings (a held waiter completes explicitly unavailable on its
// dead connection) before the fresh objects register on the new one, so
// recovery never duplicates or resurrects stale facts: the fresh source
// mints a new instance and the script's next wait with the old identity
// completes immediately with the new snapshot.

#include <QDBusConnection>
#include <QString>

#include <functional>

namespace KWin
{

struct DedicatedEndpointHooks {
    // Register (or healthy no-op) each endpoint on the current dedicated
    // connection; true only when service and object both registered.
    std::function<bool()> ensureGroup;
    std::function<bool()> ensureGesture;
    // Destroy the previous binding for one endpoint on reconnect.
    std::function<void()> resetGroupBinding;
    std::function<void()> resetGestureBinding;
};

inline void ensureDedicatedEndpoints(QDBusConnection &bus, const QString &busName, bool &groupAvailable,
    bool &gestureAvailable, const DedicatedEndpointHooks &hooks)
{
    const auto ensureConnected = [&]() -> bool {
        if (bus.isConnected()) {
            return true;
        }
        if (busName.isEmpty()) {
            return false;
        }
        // Stale named handle: drop it before a fresh connect so the name
        // is never double-registered.
        QDBusConnection::disconnectFromBus(busName);
        bus = QDBusConnection::connectToBus(QDBusConnection::SessionBus, busName);
        if (!bus.isConnected()) {
            return false;
        }
        // A (re)connected bus invalidates both previous bindings, not
        // only the reconnecting endpoint's (see header note).
        groupAvailable = false;
        gestureAvailable = false;
        if (hooks.resetGroupBinding) {
            hooks.resetGroupBinding();
        }
        if (hooks.resetGestureBinding) {
            hooks.resetGestureBinding();
        }
        return true;
    };
    if (!groupAvailable || !bus.isConnected()) {
        if (ensureConnected()) {
            groupAvailable = hooks.ensureGroup();
        }
    }
    // Gesture lifecycle endpoint stays independent of the other outcome,
    // so one failure never hides another service.
    if (!gestureAvailable || !bus.isConnected()) {
        if (ensureConnected()) {
            gestureAvailable = hooks.ensureGesture();
        }
    }
}

} // namespace KWin
