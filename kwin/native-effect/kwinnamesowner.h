#pragma once

// Asynchronously tracked org.kde.KWin bus owner, shared by the
// presentation-facts and gesture-facts sources (identical authorization
// semantics, one owner). Qt-only: no KWin headers.
//
// The owner identity is obtained without ever blocking the caller's
// (compositor) thread on a synchronous RPC:
//   - a QDBusServiceWatcher restricted to org.kde.KWin reports owner
//     changes for that name only (per-service match rules at the bus
//     daemon), so unrelated name churn elsewhere on the bus never wakes
//     the compositor;
//   - one single-flight asynchronous GetNameOwner query at construction
//     fills the state that predates the watcher subscription.
// State is applied in receive order: the watcher is subscribed before
// the initial query is issued, every applied name change advances an
// epoch, and a query reply is applied only when no name change has been
// applied since the query was issued, so a late reply can never
// resurrect a superseded owner. An empty owner means unknown or
// currently unowned and fails closed. refreshIfUnknown() is the only
// re-query path: event-driven from a denied call on the serving thread,
// single-flight, never a timer or a recurring poll.
//
// The owner-changed callback runs synchronously after each applied
// change (including revocation to the empty owner); the sources use it
// to cancel a waiter armed by a superseded owner (AccessDenied, no fact
// payload) instead of letting it receive a later snapshot.

#include <QDBusConnection>
#include <QDBusMessage>
#include <QDBusPendingCall>
#include <QDBusPendingCallWatcher>
#include <QDBusPendingReply>
#include <QDBusServiceWatcher>
#include <QObject>
#include <QString>

#include <cstdint>
#include <functional>
#include <utility>

namespace KWin
{

class KwinNameOwnerTracker
{
public:
    using OwnerChangedCallback = std::function<void(const QString &newOwner)>;

    explicit KwinNameOwnerTracker(const QDBusConnection &connection, QObject *context)
        : m_connection(connection)
        , m_watcher(QStringLiteral("org.kde.KWin"), m_connection,
                    QDBusServiceWatcher::WatchForOwnerChange, context)
    {
        QObject::connect(&m_watcher, &QDBusServiceWatcher::serviceOwnerChanged, &m_watcher,
            [this](const QString &, const QString &, const QString &newOwner) {
                ++m_epoch;
                m_owner = newOwner;
                if (m_changed) {
                    m_changed(m_owner);
                }
            });
        refreshAsync();
    }

    void setOwnerChangedCallback(OwnerChangedCallback callback)
    {
        m_changed = std::move(callback);
    }

    bool isOwner(const QString &sender) const
    {
        return !sender.isEmpty() && !m_owner.isEmpty() && sender == m_owner;
    }

    // Event-driven self-heal for a still-unknown owner (initial query
    // raced a registration, or the connection was not yet up): issues
    // the single-flight async query. No-op while an owner is known.
    void refreshIfUnknown()
    {
        if (m_owner.isEmpty()) {
            refreshAsync();
        }
    }

private:
    void refreshAsync()
    {
        if (m_queryInFlight || !m_connection.isConnected()) {
            return;
        }
        QDBusMessage message = QDBusMessage::createMethodCall(QStringLiteral("org.freedesktop.DBus"),
            QStringLiteral("/org/freedesktop/DBus"), QStringLiteral("org.freedesktop.DBus"),
            QStringLiteral("GetNameOwner"));
        message.setArguments({QStringLiteral("org.kde.KWin")});
        const quint64 epoch = m_epoch;
        m_queryInFlight = true;
        // The service watcher also owns the in-flight query watcher.
        auto *watcher = new QDBusPendingCallWatcher(m_connection.asyncCall(message), &m_watcher);
        QObject::connect(watcher, &QDBusPendingCallWatcher::finished, &m_watcher, [this, watcher, epoch]() {
            m_queryInFlight = false;
            const QDBusPendingReply<QString> reply = *watcher;
            watcher->deleteLater();
            if (epoch != m_epoch) {
                // A name change was applied after this query was issued:
                // never resurrect that older state.
                return;
            }
            // An error reply (name currently unowned) leaves the cache
            // empty: unknown/unowned fails closed until a change arrives.
            m_owner = reply.isValid() ? reply.value() : QString();
            if (m_changed) {
                m_changed(m_owner);
            }
        });
    }

    QDBusConnection m_connection;
    bool m_queryInFlight = false;
    quint64 m_epoch = 0;
    QString m_owner;
    OwnerChangedCallback m_changed;
    QDBusServiceWatcher m_watcher;
};

} // namespace KWin
