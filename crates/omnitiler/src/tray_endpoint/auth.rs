use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator};
use zbus::message::{Header, Message, Sequence};
use zbus::{MatchRule, message::Type};

use super::{KWIN_SERVICE, NAME_HAS_NO_OWNER, SERVICE};

const OWNER_HISTORY_CAPACITY: usize = 64;

/// Fail-closed publisher check: the sender unique name must equal the
/// cached current org.kde.KWin owner epoch (receive-ordered serving
/// stream: startup baseline plus daemon NameOwnerChanged payloads). Any
/// missing value, mismatch, or non-unique name refuses. Same-UID session
/// bus callers are trusted beyond this: no executable allowlist, no /proc
/// or pidfd bindings.
pub(super) fn authorized_publisher(cached_owner: Option<&str>, publisher: Option<&str>) -> bool {
    let (Some(cached), Some(publisher)) = (cached_owner, publisher) else {
        return false;
    };

    cached == publisher
        && zbus::names::UniqueName::try_from(cached).is_ok()
        && zbus::names::UniqueName::try_from(publisher).is_ok()
}

/// Fail-closed check of a sender against a resolved expected owner (the
/// receive-ordered owner as of the request's own position). The cached
/// epoch is checked separately inside [`super::TrayState::publish_snapshot_from`].
pub(super) fn publisher_is_authorized(publisher: &str, expected_owner: Option<&str>) -> bool {
    let Some(expected) = expected_owner else {
        return false;
    };
    expected == publisher && zbus::names::UniqueName::try_from(publisher).is_ok()
}

/// Receive-ordered KWin-owner authority on the serving connection,
/// mirroring the broker admission pattern: an unfiltered armed iterator
/// observes every message in receive order, a drainer thread applies
/// daemon `NameOwnerChanged` payloads in that order, and a publication
/// resolves the owner as of its own request position (waiting until the
/// drainer has processed everything up to it). No per-publication live
/// bus query: the single fallback live fetch exists only while the
/// startup baseline is unknown, exactly like broker admission.
#[derive(Debug)]
struct TrayAuthInner {
    closed: bool,
    baseline_position: Option<Sequence>,
    baseline_unknown: bool,
    baseline_is_recovery: bool,
    owner_history: VecDeque<(Sequence, Option<String>)>,
    owner_history_evicted_through: Option<Sequence>,
    processed_through: Option<Sequence>,
    pending: HashMap<Sequence, Vec<Waker>>,
    requests: HashMap<(String, u32), RequestSlot>,
    next_request_id: u64,
}

#[derive(Debug)]
enum RequestSlot {
    Ticket { id: u64, position: Sequence },
    Ambiguous { outstanding: usize },
}

/// Registration guard for one in-flight publication (broker ticket
/// pattern): the serving wrapper registers the dispatched `Message`
/// (direct receive position) before the generated handler future starts
/// and retains the ticket until that future resolves. A duplicate
/// in-flight sender/serial becomes ambiguous and cannot claim a
/// position (fail closed).
pub(super) struct TrayRequestTicket {
    auth: Arc<TrayAuth>,
    key: (String, u32),
    id: u64,
}

impl Drop for TrayRequestTicket {
    fn drop(&mut self) {
        let mut guard = self.auth.inner.lock().unwrap_or_else(|e| e.into_inner());
        let remove = match guard.requests.get_mut(&self.key) {
            Some(RequestSlot::Ticket { id, .. }) => *id == self.id,
            Some(RequestSlot::Ambiguous { outstanding }) => {
                *outstanding = outstanding.saturating_sub(1);
                *outstanding == 0
            }
            None => false,
        };
        if remove {
            guard.requests.remove(&self.key);
        }
    }
}

#[derive(Debug)]
pub(super) struct TrayAuth {
    inner: Mutex<TrayAuthInner>,
    connection_unique: String,
    server_guid: String,
    recovery_lock: async_lock::Mutex<()>,
}

struct PendingWaiter<'a> {
    auth: &'a TrayAuth,
    target: Sequence,
}

impl Future for PendingWaiter<'_> {
    type Output = bool;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<bool> {
        let mut guard = self.auth.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return Poll::Ready(false);
        }
        if guard
            .processed_through
            .is_some_and(|processed| processed >= self.target)
        {
            return Poll::Ready(true);
        }
        // Append-if-distinct on every Pending poll (broker pattern): a
        // future repolled with a changed waker (executor/task move)
        // registers the new one, and will_wake dedup keeps repeated
        // polls with the same waker from piling up entries. No
        // per-waiter removal: a shared waker entry may belong to
        // another still-pending waiter.
        let entry = guard.pending.entry(self.target).or_default();
        if !entry.iter().any(|waker| waker.will_wake(cx.waker())) {
            entry.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

impl TrayAuth {
    pub(super) fn new(connection_unique: String, server_guid: String) -> Self {
        Self {
            inner: Mutex::new(TrayAuthInner {
                closed: false,
                baseline_position: None,
                baseline_unknown: false,
                baseline_is_recovery: false,
                owner_history: VecDeque::new(),
                owner_history_evicted_through: None,
                processed_through: None,
                pending: HashMap::new(),
                requests: HashMap::new(),
                next_request_id: 0,
            }),
            connection_unique,
            server_guid,
            recovery_lock: async_lock::Mutex::new(()),
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).closed
    }

    pub(super) fn close(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return;
        }
        guard.closed = true;
        let pending: Vec<Waker> = guard.pending.drain().flat_map(|(_, w)| w).collect();
        drop(guard);
        for waker in pending {
            waker.wake();
        }
    }

    pub(super) fn register_request(
        self: &Arc<Self>,
        message: &Message,
    ) -> Option<TrayRequestTicket> {
        let key = (
            message.header().sender()?.to_string(),
            message.header().primary().serial_num().get(),
        );
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return None;
        }
        guard.next_request_id = guard.next_request_id.wrapping_add(1);
        let id = guard.next_request_id;
        let position = message.recv_position();
        let slot = match guard.requests.get(&key) {
            None => RequestSlot::Ticket { id, position },
            Some(RequestSlot::Ticket { .. }) => RequestSlot::Ambiguous { outstanding: 2 },
            Some(RequestSlot::Ambiguous { outstanding }) => RequestSlot::Ambiguous {
                outstanding: outstanding.saturating_add(1),
            },
        };
        guard.requests.insert(key.clone(), slot);
        Some(TrayRequestTicket {
            auth: Arc::clone(self),
            key,
            id,
        })
    }

    /// Receive position of the request this handler is serving, or
    /// `None` when the registration is missing or ambiguous.
    pub(super) fn is_bound_to(&self, connection: &zbus::Connection) -> bool {
        connection
            .unique_name()
            .is_some_and(|name| name.as_str() == self.connection_unique)
            && connection.server_guid().to_string() == self.server_guid
    }

    pub(super) fn claim_request(&self, header: &Header<'_>) -> Option<Sequence> {
        let key = (
            header.sender()?.to_string(),
            header.primary().serial_num().get(),
        );
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return None;
        }
        match guard.requests.get(&key) {
            Some(RequestSlot::Ticket { position, .. }) => Some(*position),
            _ => None,
        }
    }

    async fn wait_for_processed(&self, target: Sequence) -> bool {
        PendingWaiter { auth: self, target }.await
    }

    pub(super) fn note_selected_owner_change(
        &self,
        position: Sequence,
        new_owner: Option<&str>,
    ) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed
            || guard
                .baseline_position
                .is_some_and(|baseline| position <= baseline)
            || guard
                .owner_history
                .back()
                .is_some_and(|(known, _)| *known >= position)
        {
            return false;
        }
        guard
            .owner_history
            .push_back((position, new_owner.map(str::to_owned)));
        if guard.owner_history.len() > OWNER_HISTORY_CAPACITY
            && let Some((evicted, _)) = guard.owner_history.pop_front()
        {
            guard.owner_history_evicted_through = Some(evicted);
        }
        true
    }

    /// A later transition revokes the historical owner. Return the owner
    /// and its position together, so a racing transition cannot attach
    /// a new epoch to the old owner.
    pub(super) fn owner_at(&self, target: Sequence) -> Option<(Sequence, Option<String>)> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return None;
        }
        guard
            .owner_history
            .back()
            .filter(|(position, _)| *position <= target)
            .cloned()
    }

    /// Proven-ordering check for same-request baseline adoption: the
    /// latest entry is exactly the proven one, and no other entry sits
    /// after `target` (a transition between the request and the fallback
    /// reply refuses; a future state is never trusted for an earlier
    /// call).
    pub(super) fn no_transition_since(
        &self,
        target: Sequence,
        proven_latest: Sequence,
        expected: Option<&str>,
    ) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return false;
        }
        // Bounded history: an evicted entry inside (target, proven]
        // would hide a transition (including A->B->A) from the scan
        // below, so the proof refuses instead of trusting the suffix.
        if guard
            .owner_history_evicted_through
            .is_some_and(|evicted| evicted > target)
        {
            return false;
        }
        guard.owner_history.back().is_some_and(|(position, owner)| {
            *position == proven_latest && owner.as_deref() == expected
        }) && !guard
            .owner_history
            .iter()
            .any(|(position, _)| *position > target && *position != proven_latest)
    }

    fn baseline_unknown(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .baseline_unknown
    }

    pub(super) fn mark_processed(&self, position: Sequence) {
        let wakers: Vec<Waker> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .processed_through
                .is_some_and(|processed| processed >= position)
            {
                return;
            }
            guard.processed_through = Some(position);
            let ready: Vec<Sequence> = guard
                .pending
                .keys()
                .copied()
                .filter(|target| *target <= position)
                .collect();
            ready
                .into_iter()
                .flat_map(|target| guard.pending.remove(&target).unwrap_or_default())
                .collect()
        };
        for waker in wakers {
            waker.wake();
        }
    }

    /// The single recovery baseline established by a handler fallback
    /// (never the startup baseline): its history entry must still be
    /// retained and the drainer must have processed through it, so the
    /// retained ordering proves every transition up to it.
    fn established_recovery_baseline(&self) -> Option<(Sequence, Option<String>)> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return None;
        }
        if !guard.baseline_is_recovery {
            return None;
        }
        let position = guard.baseline_position?;
        if !guard
            .processed_through
            .is_some_and(|processed| processed >= position)
        {
            return None;
        }
        guard
            .owner_history
            .iter()
            .find(|(known, _)| *known == position)
            .map(|(_, owner)| (position, owner.clone()))
    }

    /// Reuse the established recovery baseline for an earlier request:
    /// proven ordering (no transition since the request, per
    /// `no_transition_since`) shows the baseline owner was already the
    /// owner at the request's position. `publish_locked` revalidates
    /// the same proof under the operation lock, so a real transition
    /// noted after resolution still fails closed.
    fn recovery_baseline_reuse(
        &self,
        target: Sequence,
    ) -> Option<(Option<String>, Sequence, Sequence)> {
        let (position, owner) = self.established_recovery_baseline()?;
        self.no_transition_since(target, position, owner.as_deref())
            .then_some((owner, target, position))
    }

    pub(super) fn store_baseline(
        &self,
        position: Sequence,
        owner: Option<String>,
        recovery: bool,
    ) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed || guard.baseline_position.is_some() {
            return false;
        }
        guard.baseline_position = Some(position);
        guard.baseline_unknown = false;
        if recovery {
            guard.baseline_is_recovery = true;
        }
        // Insert in receive order: a racing newer signal may already be
        // noted ahead of this reply position; appending behind it would
        // corrupt latest-owner ordering.
        let insert_at = guard
            .owner_history
            .iter()
            .position(|(known, _)| *known > position)
            .unwrap_or(guard.owner_history.len());
        guard.owner_history.insert(insert_at, (position, owner));
        true
    }

    pub(super) fn mark_baseline_unknown(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.baseline_position.is_none() {
            guard.baseline_unknown = true;
        }
    }

    pub(super) fn latest_owner(&self) -> Option<Option<String>> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.closed {
            return None;
        }
        guard.owner_history.back().map(|(_, owner)| owner.clone())
    }

    /// Resolve the KWin owner expected for a publication holding this
    /// ticket: read the request's receive position, wait until everything
    /// up to it is processed, then read
    /// the receive-ordered owner at that position. Returns
    /// `(expected, target, proven_latest_position)`. The sole live-query
    /// fallback runs only while the startup baseline is unknown (broker
    /// admission pattern); its reply position then becomes the baseline,
    /// once, and this same request may proceed only under proven
    /// ordering (no transition since the request and the fallback).
    /// Overlapping publications reuse that single established recovery
    /// baseline under the same proven ordering instead of racing to
    /// store a second one.
    /// `None` refuses: closed (including later terminal loss — stale
    /// owners never authorize), ambiguous, revoked, or unknown. A known
    /// unowned name also refuses via the empty expected value.
    pub(super) async fn resolve_authorized_owner(
        &self,
        header: &Header<'_>,
        connection: &zbus::Connection,
    ) -> Option<(Option<String>, Sequence, Sequence)> {
        let target = self.claim_request(header)?;
        if !self.wait_for_processed(target).await {
            return None;
        }
        if let Some((proven_latest, expected)) = self.owner_at(target) {
            return Some((expected, target, proven_latest));
        }
        // Owner miss: single flight through the recovery lock. Every
        // miss acquires it once (the steady valid path already
        // returned via owner_at above), so no reuse/unknown read
        // outside the lock can race a winner storing the baseline in
        // an unlock interval. The first publisher inside establishes
        // the one recovery baseline; the rest double-check (owner,
        // then proven reuse) and reuse it — including when this
        // publisher's own query would have failed after a racing one
        // succeeded. The drainer never takes this lock and resolution
        // precedes the operation lock, so the bounded query cannot
        // deadlock against either; cancelling this future drops the
        // guard and the next publisher retries the fallback.
        let _recovery_flight = self.recovery_lock.lock().await;
        if let Some((proven_latest, expected)) = self.owner_at(target) {
            return Some((expected, target, proven_latest));
        }
        // Reuse the established recovery baseline only under proven
        // ordering for this earlier request (transitions in between,
        // including A->B->A, fail closed here and again under the
        // operation lock in `publish_locked`).
        if let Some(reuse) = self.recovery_baseline_reuse(target) {
            return Some(reuse);
        }
        // Drain through the reply *before* recording the baseline,
        // or the cutoff could hide the intervening owner transitions.
        if self.baseline_unknown()
            && !self.is_closed()
            && let Some((position, owner)) = with_owner_deadline(OWNER_QUERY_TIMEOUT, async {
                query_kwin_owner_positioned(connection).await.ok()
            })
            .await
            && self.wait_for_processed(position).await
            && self.store_baseline(position, owner.clone(), true)
            && self.no_transition_since(target, position, owner.as_deref())
        {
            return Some((owner, target, position));
        }
        None
    }
}

pub(super) fn arm(blocking: &Connection) -> zbus::Result<(Arc<TrayAuth>, MessageIterator)> {
    // Broker pattern verbatim: activate the unfiltered iterator here,
    // before the caller issues any blocking RPC, and start draining it
    // immediately (the caller spawns the drainer before AddMatch or any
    // owner query, so the bounded stream can never fill and stall the
    // socket reader).
    let unique = blocking
        .unique_name()
        .ok_or_else(|| zbus::Error::Failure("tray connection has no unique name".to_owned()))?
        .to_string();
    let guid = blocking.inner().server_guid().to_string();
    let auth = Arc::new(TrayAuth::new(unique, guid));
    Ok((auth, MessageIterator::from(blocking)))
}

/// Namespace-scoped owner-change subscriptions (broker AddMatch pattern):
/// `org.kde.*` covers KWin and the watcher, `com.omnitiler.*` covers our
/// own service name. Runs only after the drainer is consuming the stream.
/// Each rule is one synchronous AddMatch call; the drainer ignores other
/// namespaces' names.
pub(super) fn subscribe_owner_changes(connection: &Connection) -> zbus::Result<()> {
    for rule in tray_owner_match_rules()? {
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "AddMatch",
                &(rule,),
            )
            .map(|_| ())?;
    }
    Ok(())
}

fn tray_owner_match_rules() -> zbus::Result<Vec<String>> {
    let mut rules = Vec::new();
    for namespace in ["org.kde", "com.omnitiler"] {
        rules.push(
            MatchRule::builder()
                .msg_type(Type::Signal)
                .sender("org.freedesktop.DBus")?
                .interface("org.freedesktop.DBus")?
                .member("NameOwnerChanged")?
                .arg0ns(namespace)?
                .build()
                .to_string(),
        );
    }
    Ok(rules)
}

pub(super) fn is_name_owner_changed_signal(message: &Message) -> bool {
    // Exact daemon origin only: the armed stream is unfiltered, so a
    // direct unicast forged NameOwnerChanged from any sender must never
    // count (AddMatch routing does not protect this stream).
    let header = message.header();
    header.message_type() == Type::Signal
        && header
            .sender()
            .is_some_and(|s| s.as_str() == "org.freedesktop.DBus")
        && header
            .path()
            .is_some_and(|p| p.as_str() == "/org/freedesktop/DBus")
        && header
            .interface()
            .is_some_and(|i| i.as_str() == "org.freedesktop.DBus")
        && header
            .member()
            .is_some_and(|m| m.as_str() == "NameOwnerChanged")
}

/// Decode a GetNameOwner reply (broker pattern): the reply's receive
/// position orders the observation; a `NameHasNoOwner` method error is a
/// known unowned answer at that error message's position.
fn decode_name_owner(reply: zbus::Result<Message>) -> zbus::Result<(Sequence, Option<String>)> {
    match reply {
        Ok(message) => {
            let position = message.recv_position();
            let owner: String = message.body().deserialize()?;
            if owner.is_empty() || owner == NAME_HAS_NO_OWNER {
                Ok((position, None))
            } else {
                Ok((position, Some(owner)))
            }
        }
        Err(zbus::Error::MethodError(name, _, message)) if name.as_str() == NAME_HAS_NO_OWNER => {
            Ok((message.recv_position(), None))
        }
        Err(error) => Err(error),
    }
}

fn query_kwin_owner_blocking(connection: &Connection) -> zbus::Result<(Sequence, Option<String>)> {
    decode_name_owner(connection.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetNameOwner",
        &(KWIN_SERVICE,),
    ))
}

/// Capture the startup KWin baseline on the serving connection: one
/// blocking owner query whose reply receive position becomes the baseline.
/// Signals at or before it are already reflected and ignored by the
/// ordered history. Returns `true` on failure (unknown: fail-closed with
/// one bounded diagnostic, handler fallback recovers later). Must run
/// only while the drainer consumes the stream.
pub(super) fn capture_kwin_baseline(connection: &Connection, auth: &TrayAuth) -> bool {
    match query_kwin_owner_blocking(connection) {
        Ok((position, owner)) => {
            auth.store_baseline(position, owner, false);
            false
        }
        Err(_) => {
            auth.mark_baseline_unknown();
            true
        }
    }
}

async fn query_kwin_owner_positioned(
    connection: &zbus::Connection,
) -> zbus::Result<(Sequence, Option<String>)> {
    decode_name_owner(
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &(KWIN_SERVICE,),
            )
            .await,
    )
}

pub(super) fn tray_name_lost_after_acquire(
    name: &str,
    new_owner: Option<&str>,
    our_unique: Option<&str>,
    acquired: bool,
) -> bool {
    acquired && name == SERVICE && our_unique.is_some() && new_owner != our_unique
}

/// Bounded deadline for the one remaining owner lookup path: the
/// baseline-unknown fallback fetch during receive-ordered authorization.
/// zbus has no built-in timeout on the query, so a hang becomes `None`
/// (fail-closed refusal): the hung query future is dropped and a later
/// publication retries. Generic over the query output.
const OWNER_QUERY_TIMEOUT: Duration = Duration::from_secs(2);

async fn with_owner_deadline<T>(
    timeout: Duration,
    query: impl Future<Output = Option<T>>,
) -> Option<T> {
    use std::pin::pin;
    let mut query = pin!(query);
    let mut timer = pin!(async_io::Timer::after(timeout));
    // A timer win yields the outer `None`, which `flatten` maps to the same
    // fail-closed `None` as a genuine result; the hung query is dropped on
    // cancellation.
    std::future::poll_fn(|cx| {
        if let Poll::Ready(value) = query.as_mut().poll(cx) {
            return Poll::Ready(Some(value));
        }
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        Poll::Pending
    })
    .await
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::{authorized_publisher, publisher_is_authorized};
    use crate::test_private_bus::PrivateBus;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn publisher_must_equal_the_resolved_kwin_owner() {
        assert!(publisher_is_authorized(":1.1", Some(":1.1")));
        assert!(!publisher_is_authorized(":1.1", Some(":1.2")));
        assert!(!publisher_is_authorized(":1.1", None));
        assert!(!publisher_is_authorized(
            "not-a-unique-name",
            Some("not-a-unique-name")
        ));
    }

    #[test]
    fn owner_query_deadline_fails_closed_and_releases_the_operation_lock() {
        // Row P: a hung KWin-owner lookup awaited under the publication lock
        // times out to `None` (fail-closed), drops the hung query, and
        // releases the lock; a later fresh query still resolves.
        let endpoint = super::super::TrayEndpoint::new(Some(":org.kwin"));
        zbus::block_on(async {
            let _operation_guard = endpoint.operation_lock.lock().await;
            let owner = super::with_owner_deadline(
                Duration::from_millis(20),
                std::future::pending::<Option<String>>(),
            )
            .await;
            assert_eq!(owner, None, "hung owner query must fail closed");
            drop(_operation_guard);
        });
        assert!(
            endpoint.operation_lock.try_lock().is_some(),
            "deadline must release the operation lock"
        );
        let owner = zbus::block_on(super::with_owner_deadline(Duration::from_secs(2), async {
            Some(":org.kwin".to_owned())
        }));
        assert_eq!(owner.as_deref(), Some(":org.kwin"));
    }

    #[test]
    fn authorization_requires_sender_equal_to_cached_owner() {
        assert!(authorized_publisher(Some(":1.1"), Some(":1.1")));
        // Cached epoch moved: the stale sender refuses fail-closed.
        assert!(!authorized_publisher(Some(":1.2"), Some(":1.1")));
        assert!(!authorized_publisher(Some(":1.1"), Some(":1.2")));
        assert!(!authorized_publisher(Some(":1.1"), None));
        assert!(!authorized_publisher(None, Some(":1.1")));
        assert!(!authorized_publisher(
            Some("not-a-unique-name"),
            Some("not-a-unique-name")
        ));
    }

    #[test]
    fn post_subscribe_owner_change_is_visible_on_armed_serving_stream() {
        // Pins the mechanism behind subscribe-after-arm: a KWin change after
        // subscription is sequenced on the armed serving stream, and folding
        // its payload in receive order (after the baseline floor) converges
        // the cached epoch exactly.
        let bus = PrivateBus::start();
        let serving = bus.session();
        let (auth, messages) = super::arm(&serving).expect("arm serving connection");
        super::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        assert!(!super::capture_kwin_baseline(&serving, &auth));
        assert_eq!(auth.latest_owner(), Some(None));
        let mut state = super::super::TrayState::default();
        let holder = bus.session();
        holder
            .request_name_with_flags(
                super::super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("holder acquires the KWin name");
        let holder_unique = holder
            .unique_name()
            .map(|name| name.to_string())
            .expect("holder has a unique name");
        let mut seen_position = None;
        for message in messages {
            let message = message.expect("queued message reads");
            let position = message.recv_position();
            if super::is_name_owner_changed_signal(&message) {
                let (name, _old, new): (String, String, String) =
                    message.body().deserialize().expect("owner signal parses");
                if name == super::super::KWIN_SERVICE {
                    let owner = if new.is_empty() {
                        None
                    } else {
                        Some(new.as_str())
                    };
                    auth.note_selected_owner_change(position, owner);
                    state.owner_changed(owner);
                    seen_position = Some(position);
                    auth.mark_processed(position);
                    break;
                }
            }
            auth.mark_processed(position);
        }
        let seen_position = seen_position.expect("post-subscribe acquire is queued");
        assert_eq!(state.owner.as_deref(), Some(holder_unique.as_str()));
        assert_eq!(
            auth.owner_at(seen_position),
            Some((seen_position, Some(holder_unique.clone())))
        );
    }

    #[test]
    fn service_loss_decision_uses_ordered_acquire_state() {
        // The drainer marks acquisition only from the ordered stream and
        // decides loss purely from (name, new owner, ours, acquired):
        // pre-acquisition signals never count, post-acquisition loss is
        // terminal, and a closed authority refuses instead of retaining a
        // stale owner.
        assert!(!super::tray_name_lost_after_acquire(
            super::super::SERVICE,
            Some(":1.9"),
            Some(":1.9"),
            false
        ));
        assert!(!super::tray_name_lost_after_acquire(
            super::super::SERVICE,
            Some(":1.9"),
            Some(":1.9"),
            true
        ));
        assert!(super::tray_name_lost_after_acquire(
            super::super::SERVICE,
            None,
            Some(":1.9"),
            true
        ));
        assert!(super::tray_name_lost_after_acquire(
            super::super::SERVICE,
            Some(":1.2"),
            Some(":1.9"),
            true
        ));
        assert!(!super::tray_name_lost_after_acquire(
            super::super::KWIN_SERVICE,
            None,
            Some(":1.9"),
            true
        ));
        assert!(!super::tray_name_lost_after_acquire(
            super::super::SERVICE,
            None,
            None,
            true
        ));
        let auth = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        auth.close();
        assert!(auth.is_closed());
        assert_eq!(auth.latest_owner(), None);
        let probe = zbus::Message::method_call(super::super::OBJECT, super::super::METHOD)
            .expect("method call builds")
            .build(&())
            .expect("message builds");
        assert_eq!(auth.owner_at(probe.recv_position()), None);
    }

    #[test]
    fn pending_waiter_refreshes_changed_waker() {
        // A waiter repolled with a changed waker (task/executor move)
        // must register the new waker (append-if-distinct by will_wake,
        // broker pattern): it is woken exactly once despite repeated
        // same-waker polls, rather than never.
        use std::pin::Pin;
        use std::sync::atomic::AtomicUsize;
        use std::task::{Context, Poll, Wake, Waker};

        struct CountingWaker(Arc<AtomicUsize>);

        impl Wake for CountingWaker {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }

            fn wake_by_ref(self: &Arc<Self>) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let auth = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        let probe = zbus::Message::method_call(super::super::OBJECT, super::super::METHOD)
            .expect("method call builds")
            .build(&())
            .expect("message builds");
        let target = probe.recv_position();
        let first_wakes = Arc::new(AtomicUsize::new(0));
        let second_wakes = Arc::new(AtomicUsize::new(0));
        let first = Waker::from(Arc::new(CountingWaker(Arc::clone(&first_wakes))));
        let second = Waker::from(Arc::new(CountingWaker(Arc::clone(&second_wakes))));
        let mut waiter = super::PendingWaiter {
            auth: &auth,
            target,
        };
        let mut first_cx = Context::from_waker(&first);
        assert!(matches!(
            Pin::new(&mut waiter).poll(&mut first_cx),
            Poll::Pending
        ));
        let mut second_cx = Context::from_waker(&second);
        assert!(matches!(
            Pin::new(&mut waiter).poll(&mut second_cx),
            Poll::Pending
        ));
        assert!(matches!(
            Pin::new(&mut waiter).poll(&mut second_cx),
            Poll::Pending
        ));
        auth.mark_processed(target);
        assert_eq!(
            second_wakes.load(Ordering::SeqCst),
            1,
            "changed waker must be woken exactly once (deduped)"
        );
        assert_eq!(
            first_wakes.load(Ordering::SeqCst),
            1,
            "earlier distinct waker registration is retained under append-if-distinct"
        );
        assert!(matches!(
            Pin::new(&mut waiter).poll(&mut second_cx),
            Poll::Ready(true)
        ));
    }

    #[test]
    fn request_ticket_claims_direct_message_position() {
        // The serving wrapper registers the dispatched Message directly
        // (broker pattern): the handler claims that exact receive
        // position by sender/serial, a duplicate registration makes the
        // slot ambiguous (fail closed), and ticket drop releases it.
        use std::num::NonZeroU32;
        let auth = Arc::new(super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned()));
        let message = zbus::Message::method_call(super::super::OBJECT, super::super::METHOD)
            .expect("method call builds")
            .interface(super::super::INTERFACE)
            .expect("interface sets")
            .sender(":1.7")
            .expect("sender sets")
            .serial(NonZeroU32::new(9).expect("nonzero serial"))
            .build(&(3, "alpha", 0, true, "", true, true, "null"))
            .expect("message builds");
        let position = message.recv_position();
        let ticket = super::TrayAuth::register_request(&auth, &message).expect("ticket registers");
        assert_eq!(auth.claim_request(&message.header()), Some(position));
        let duplicate =
            super::TrayAuth::register_request(&auth, &message).expect("duplicate registers");
        assert_eq!(
            auth.claim_request(&message.header()),
            None,
            "duplicate in-flight sender/serial must fail closed"
        );
        drop(ticket);
        drop(duplicate);
        assert_eq!(auth.claim_request(&message.header()), None);
        let fresh = super::TrayAuth::register_request(&auth, &message)
            .expect("fresh ticket registers after release");
        assert_eq!(auth.claim_request(&message.header()), Some(position));
        drop(fresh);
    }

    #[test]
    fn failed_baseline_fallback_adopts_proven_owner_and_publication_activates() {
        // Regression: startup capture failed (baseline unknown), so the
        // first authenticated publication triggers the one live fallback.
        // With proven ordering (no transition since the request and the
        // fallback, drainer-processed), the proven owner is adopted into
        // the still-unknown cached epoch under the operation lock and the
        // publication activates. A transition noted after the fallback
        // refuses adoption instead (never trust a future state for an
        // earlier call, never move a known owner from an unverified
        // sender).
        use std::num::NonZeroU32;
        let bus = PrivateBus::start();
        let holder = bus.session();
        holder
            .request_name_with_flags(
                super::super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("holder acquires the KWin name");
        let holder_unique = holder
            .unique_name()
            .map(|name| name.to_string())
            .expect("holder has a unique name");
        let serving = bus.session();
        let (auth, messages) = super::arm(&serving).expect("arm serving connection");
        super::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        auth.mark_baseline_unknown();
        let endpoint = super::super::TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
        // Drainer-lite: notes KWin transitions and marks every message
        // processed, exactly the ordering the fallback barrier waits on.
        let drain_auth = Arc::clone(&auth);
        let drainer = thread::spawn(move || {
            for message in messages {
                if drain_auth.is_closed() {
                    break;
                }
                let Ok(message) = message else { break };
                let position = message.recv_position();
                if super::is_name_owner_changed_signal(&message)
                    && let Ok((name, _old, new)) =
                        message.body().deserialize::<(String, String, String)>()
                    && name == super::super::KWIN_SERVICE
                {
                    let owner = if new.is_empty() {
                        None
                    } else {
                        Some(new.as_str())
                    };
                    drain_auth.note_selected_owner_change(position, owner);
                }
                drain_auth.mark_processed(position);
            }
        });
        let snapshot = || super::super::Snapshot {
            generation: "alpha".to_owned(),
            revision: 0,
            enabled: true,
            current_output: String::new(),
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
            roster: None,
        };
        let message = zbus::Message::method_call(super::super::OBJECT, super::super::METHOD)
            .expect("method call builds")
            .interface(super::super::INTERFACE)
            .expect("interface sets")
            .sender(holder_unique.as_str())
            .expect("sender sets")
            .serial(NonZeroU32::new(9).expect("nonzero serial"))
            .build(&(3, "alpha", 0, true, "", true, true, "null"))
            .expect("message builds");
        let ticket = super::TrayAuth::register_request(&auth, &message).expect("ticket registers");
        auth.mark_processed(message.recv_position());
        let (expected, target, proven_latest) =
            zbus::block_on(auth.resolve_authorized_owner(&message.header(), serving.inner()))
                .expect("fallback resolves the proven owner");
        assert_eq!(expected.as_deref(), Some(holder_unique.as_str()));
        let emitter =
            zbus::object_server::SignalEmitter::new(serving.inner(), super::super::OBJECT)
                .expect("publication emitter");
        let (result, _) = zbus::block_on(endpoint.publish_locked(
            &holder_unique,
            target,
            proven_latest,
            super::super::TRAY_SCHEMA,
            snapshot(),
            &emitter,
        ));
        result.unwrap();
        drop(ticket);
        let view = super::super::lock_tray_state(&endpoint.state).view(u64::MAX / 2);
        assert!(view.owner && view.current, "publication must activate");

        // Negative: a transition noted after the proven fallback blocks
        // adopting that now-stale proof into a fresh unknown epoch.
        holder
            .release_name(super::super::KWIN_SERVICE)
            .expect("holder releases the KWin name");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while auth.latest_owner() != Some(None) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(auth.latest_owner(), Some(None), "loss must be noted");
        let endpoint2 = super::super::TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
        {
            let _operation_guard = endpoint2.operation_lock.lock_blocking();
            assert!(
                endpoint2
                    .adopt_unknown_epoch_locked(&holder_unique, target, proven_latest)
                    .is_none(),
                "later transition must refuse stale adoption"
            );
        }
        let (result, _) = endpoint2.publish_authenticated_snapshot(
            &holder_unique,
            super::super::TRAY_SCHEMA,
            snapshot(),
        );
        assert_eq!(
            result.unwrap_err(),
            super::super::TrayError::UnauthorizedPublisher
        );
        assert_eq!(super::super::lock_tray_state(&endpoint2.state).owner, None);
        auth.close();
        let _ = zbus::block_on(serving.inner().clone().close());
        let _ = drainer.join();
    }

    #[test]
    fn overlapping_publication_reuses_established_recovery_baseline() {
        // Regression: after a failed startup capture, concurrent
        // publications race the one live fallback. The first publisher
        // establishes the single recovery baseline; an overlapping
        // earlier publisher must reuse it under proven ordering instead
        // of being refused by the store-once boolean. A transition
        // between the earlier request and the baseline (including
        // A->B->A), an evicted history prefix covering that interval,
        // or a real transition after resolution all stay fail-closed
        // (the last through operation-lock revalidation).
        use std::num::NonZeroU32;
        let bus = PrivateBus::start();
        let holder = bus.session();
        holder
            .request_name_with_flags(
                super::super::KWIN_SERVICE,
                zbus::fdo::RequestNameFlags::DoNotQueue.into(),
            )
            .expect("holder acquires the KWin name");
        let holder_unique = holder
            .unique_name()
            .map(|name| name.to_string())
            .expect("holder has a unique name");
        let serving = bus.session();
        let (auth, messages) = super::arm(&serving).expect("arm serving connection");
        super::subscribe_owner_changes(&serving).expect("subscribe owner changes");
        auth.mark_baseline_unknown();
        let endpoint = super::super::TrayEndpoint::new(None).with_serving_auth(Arc::clone(&auth));
        // Drainer-lite: notes KWin transitions and marks every message
        // processed, exactly the ordering the fallback barrier waits on.
        let drain_auth = Arc::clone(&auth);
        let drainer = thread::spawn(move || {
            for message in messages {
                if drain_auth.is_closed() {
                    break;
                }
                let Ok(message) = message else { break };
                let position = message.recv_position();
                if super::is_name_owner_changed_signal(&message)
                    && let Ok((name, _old, new)) =
                        message.body().deserialize::<(String, String, String)>()
                    && name == super::super::KWIN_SERVICE
                {
                    let owner = if new.is_empty() {
                        None
                    } else {
                        Some(new.as_str())
                    };
                    drain_auth.note_selected_owner_change(position, owner);
                }
                drain_auth.mark_processed(position);
            }
        });
        let snapshot = || super::super::Snapshot {
            generation: "alpha".to_owned(),
            revision: 0,
            enabled: true,
            current_output: String::new(),
            current_scope: String::new(),
            tiled: true,
            default_tiled: true,
            roster: None,
        };
        let make_message = |serial: u32| {
            zbus::Message::method_call(super::super::OBJECT, super::super::METHOD)
                .expect("method call builds")
                .interface(super::super::INTERFACE)
                .expect("interface sets")
                .sender(holder_unique.as_str())
                .expect("sender sets")
                .serial(NonZeroU32::new(serial).expect("nonzero serial"))
                .build(&(3, "alpha", 0, true, "", true, true, "null"))
                .expect("message builds")
        };
        let emitter =
            zbus::object_server::SignalEmitter::new(serving.inner(), super::super::OBJECT)
                .expect("publication emitter");

        // Contended overlap: register both publications (distinct
        // serials), poll the first resolve until it holds the
        // single-flight lock at its live query (Pending), then poll
        // the second — it must queue on the lock (Pending) instead of
        // racing its own query or reading stale unknown state.
        // Completing the first establishes the baseline; the second
        // then rechecks under the lock and reuses the same proven
        // baseline, and publish activates.
        let first_message = make_message(11);
        let first_ticket =
            super::TrayAuth::register_request(&auth, &first_message).expect("ticket registers");
        let overlapping_message = make_message(12);
        let overlapping_ticket = super::TrayAuth::register_request(&auth, &overlapping_message)
            .expect("ticket registers");
        auth.mark_processed(first_message.recv_position());
        let first_header = first_message.header();
        let overlapping_header = overlapping_message.header();
        let mut first_resolve =
            Box::pin(auth.resolve_authorized_owner(&first_header, serving.inner()));
        let mut overlapping_resolve =
            Box::pin(auth.resolve_authorized_owner(&overlapping_header, serving.inner()));
        let mut poll_cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(
            matches!(
                first_resolve.as_mut().poll(&mut poll_cx),
                std::task::Poll::Pending
            ),
            "first resolve must pend at its fallback query holding the flight lock"
        );
        assert!(
            matches!(
                overlapping_resolve.as_mut().poll(&mut poll_cx),
                std::task::Poll::Pending
            ),
            "overlapping resolve must queue on the flight lock"
        );
        let (first_expected, _first_target, first_proven_latest) =
            zbus::block_on(first_resolve).expect("fallback resolves the proven owner");
        assert_eq!(first_expected.as_deref(), Some(holder_unique.as_str()));
        let (expected, target, proven_latest) = zbus::block_on(overlapping_resolve)
            .expect("overlapping publisher must reuse the established recovery baseline");
        assert_eq!(expected.as_deref(), Some(holder_unique.as_str()));
        assert_eq!(
            proven_latest, first_proven_latest,
            "overlapping publisher must reuse the single established baseline"
        );
        let (result, _) = zbus::block_on(endpoint.publish_locked(
            &holder_unique,
            target,
            proven_latest,
            super::super::TRAY_SCHEMA,
            snapshot(),
            &emitter,
        ));
        result.unwrap();
        let view = super::super::lock_tray_state(&endpoint.state).view(u64::MAX / 2);
        assert!(
            view.owner && view.current,
            "reused publication must activate"
        );

        // A real transition after resolution fails closed under the
        // operation lock instead of trusting the reused proof.
        holder
            .release_name(super::super::KWIN_SERVICE)
            .expect("holder releases the KWin name");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while auth.latest_owner() != Some(None) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(auth.latest_owner(), Some(None), "loss must be noted");
        let (result, _) = zbus::block_on(endpoint.publish_locked(
            &holder_unique,
            target,
            proven_latest,
            super::super::TRAY_SCHEMA,
            snapshot(),
            &emitter,
        ));
        assert_eq!(
            result.unwrap_err(),
            super::super::TrayError::UnauthorizedPublisher
        );

        // Unit-level negatives on fresh authorities, using real serving
        // positions as opaque receive-order ordinals.
        let query_position = |serving: &zbus::blocking::Connection| {
            super::query_kwin_owner_blocking(serving)
                .expect("owner query succeeds")
                .0
        };
        let early = query_position(&serving);
        let transition_b = query_position(&serving);
        let transition_a = query_position(&serving);
        let baseline = query_position(&serving);
        assert!(early < transition_b);
        assert!(transition_b < transition_a);
        assert!(transition_a < baseline);

        // No transition between request and baseline: reuse succeeds.
        let auth_reuse = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        auth_reuse.mark_processed(baseline);
        assert!(auth_reuse.store_baseline(baseline, Some(":1.101".to_owned()), true));
        assert_eq!(
            auth_reuse.recovery_baseline_reuse(early),
            Some((Some(":1.101".to_owned()), early, baseline))
        );

        // A->B->A between request and baseline refuses reuse.
        let auth_aba = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        auth_aba.mark_processed(baseline);
        assert!(auth_aba.note_selected_owner_change(transition_b, Some(":1.102")));
        assert!(auth_aba.note_selected_owner_change(transition_a, Some(":1.101")));
        assert!(auth_aba.store_baseline(baseline, Some(":1.101".to_owned()), true));
        assert!(!auth_aba.no_transition_since(early, baseline, Some(":1.101")));
        assert_eq!(auth_aba.recovery_baseline_reuse(early), None);

        // A single transition between request and baseline refuses reuse.
        let auth_step = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        auth_step.mark_processed(baseline);
        assert!(auth_step.note_selected_owner_change(transition_b, Some(":1.102")));
        assert!(auth_step.store_baseline(baseline, Some(":1.102".to_owned()), true));
        assert_eq!(auth_step.recovery_baseline_reuse(early), None);

        // Evicted prefix: more transitions than the bounded history
        // after the request push the interval's early entries out;
        // reuse must refuse rather than trust the retained suffix.
        let auth_evicted = super::TrayAuth::new(":1.42".to_owned(), "guid".to_owned());
        let evict_target = query_position(&serving);
        let mut last_position = evict_target;
        for index in 0..70 {
            last_position = query_position(&serving);
            let owner = if index % 2 == 0 { ":1.201" } else { ":1.202" };
            assert!(auth_evicted.note_selected_owner_change(last_position, Some(owner)));
        }
        let evict_baseline = query_position(&serving);
        assert!(evict_target < last_position);
        assert!(last_position < evict_baseline);
        auth_evicted.mark_processed(evict_baseline);
        assert!(auth_evicted.store_baseline(evict_baseline, Some(":1.202".to_owned()), true));
        assert!(!auth_evicted.no_transition_since(evict_target, evict_baseline, Some(":1.202")));
        assert_eq!(auth_evicted.recovery_baseline_reuse(evict_target), None);

        drop(first_ticket);
        drop(overlapping_ticket);
        auth.close();
        let _ = zbus::block_on(serving.inner().clone().close());
        let _ = drainer.join();
    }
}
