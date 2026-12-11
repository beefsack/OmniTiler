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
// State is applied in receive order. The watcher is subscribed before
// the initial query is issued. Name changes, the query reply, and
// incoming method calls each reach the serving thread as one event,
// posted by QtDBus when the message is received. The reply arrives
// through callWithCallback, whose receiver is registered before the call
// is sent. A QDBusPendingCallWatcher built after asyncCall is not used:
// for a reply that arrived before the watcher existed, it posts the
// completion two queued hops later, behind calls received after the
// reply, and would refuse the live owner. Every applied name change
// advances an epoch, and a query reply is applied only when no name
// change has been applied since the query was issued, so a late reply
// can never resurrect a superseded owner. An empty owner means unknown or
// currently unowned and fails closed. refreshIfUnknown() is the only
// re-query path: event-driven from a denied call on the serving thread,
// single-flight, never a timer or a recurring poll.
//
// The owner-changed callback runs synchronously after each applied
// change (including revocation to the empty owner); the sources use it
// to cancel a waiter armed by a superseded owner (AccessDenied, no fact
// payload) instead of letting it receive a later snapshot.
//
// KwinNameOwnerQueryReceiver is a moc'd QObject (callWithCallback
// resolves its slots by name), so every target that compiles a facts
// source lists this header in its sources.

#include <QDBusConnection>
#include <QDBusError>
#include <QDBusMessage>
#include <QDBusServiceWatcher>
#include <QObject>
#include <QString>

#include <cstdint>
#include <functional>
#include <memory>
#include <utility>

namespace KWin
{

// Reply sink for one GetNameOwner query. QtDBus calls exactly one slot
// per query: replied() with the owner, or failed() when the name is
// unowned or the call failed (a reply with the wrong signature becomes
// an error). The receiver must stay alive until that slot runs: QtDBus
// checks the receiver and posts the reply to it from its own thread, so
// destroying it on the serving thread while the call is pending can
// race that post and deliver into freed memory. Each query therefore
// gets its own heap receiver, which deletes itself after its one slot.
// A tracker destroyed mid-query only detaches the receiver, which then
// absorbs the reply and deletes itself. A detached receiver has no
// QObject parent: if the event loop exits before its reply arrives, that
// one receiver is leaked at process exit (expected under LSan).
class KwinNameOwnerQueryReceiver : public QObject
{
    Q_OBJECT

public:
    using Completion = std::function<void(bool replied, const QString &owner)>;

    explicit KwinNameOwnerQueryReceiver(Completion completion)
        : m_completion(std::move(completion))
    {
    }

    void detach()
    {
        m_completion = nullptr;
    }

public Q_SLOTS:
    void replied(const QString &owner)
    {
        finish(true, owner);
    }

    void failed(const QDBusError &)
    {
        finish(false, QString());
    }

private:
    void finish(bool replied, const QString &owner)
    {
        if (Completion completion = std::exchange(m_completion, nullptr)) {
            completion(replied, owner);
        }
        deleteLater();
    }

    Completion m_completion;
};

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

    ~KwinNameOwnerTracker()
    {
        if (m_query) {
            m_query->detach();
        }
    }

    KwinNameOwnerTracker(const KwinNameOwnerTracker &) = delete;
    KwinNameOwnerTracker &operator=(const KwinNameOwnerTracker &) = delete;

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
        if (m_query || !m_connection.isConnected()) {
            return;
        }
        QDBusMessage message = QDBusMessage::createMethodCall(QStringLiteral("org.freedesktop.DBus"),
            QStringLiteral("/org/freedesktop/DBus"), QStringLiteral("org.freedesktop.DBus"),
            QStringLiteral("GetNameOwner"));
        message.setArguments({QStringLiteral("org.kde.KWin")});
        m_queryEpoch = m_epoch;
        auto query = std::make_unique<KwinNameOwnerQueryReceiver>([this](bool replied, const QString &owner) {
            applyQueryResult(replied, owner);
        });
        // Receiver registered before the send: the reply is posted to
        // this thread in receive order (see the header comment). Ownership
        // passes to the receiver itself only once a call references it; an
        // unsent query (connection down) is destroyed by the unique_ptr.
        if (m_connection.callWithCallback(message, query.get(), SLOT(replied(QString)),
                SLOT(failed(QDBusError)))) {
            m_query = query.release();
        }
    }

    void applyQueryResult(bool replied, const QString &owner)
    {
        m_query = nullptr;
        if (m_queryEpoch != m_epoch) {
            // A name change was applied after this query was issued:
            // never resurrect that older state.
            return;
        }
        // An error reply (name currently unowned) leaves the cache
        // empty: unknown/unowned fails closed until a change arrives.
        m_owner = replied ? owner : QString();
        if (m_changed) {
            m_changed(m_owner);
        }
    }

    QDBusConnection m_connection;
    // The in-flight query's receiver (single flight); null when idle.
    // Never deleted by the tracker while its call is pending.
    KwinNameOwnerQueryReceiver *m_query = nullptr;
    quint64 m_queryEpoch = 0;
    quint64 m_epoch = 0;
    QString m_owner;
    OwnerChangedCallback m_changed;
    QDBusServiceWatcher m_watcher;
};

} // namespace KWin
