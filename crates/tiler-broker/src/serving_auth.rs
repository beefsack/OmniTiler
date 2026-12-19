//! Per-serving-connection authorization cache and ordered receive barrier.
//!
//! The planner serves over one authenticated session-bus connection. This
//! module creates a single unfiltered [`MessageIterator`] on that connection
//! *before* the planner object or well-known name is published; the caller
//! must start draining it immediately, before the first blocking startup RPC,
//! then register the `NameOwnerChanged` match and capture the startup
//! identity through [`subscribe_owner_changes`] and [`capture_startup_state`]
//! on that same connection. The resulting receive order is exposed to method
//! handlers:
//!
//! - every message received on the serving connection is handed to
//!   [`ServingAuth::mark_processed`] in socket order, after the owner
//!   history and caller cache have been updated;
//! - [`ServingAuth::register_request`] records the receive position of a
//!   dispatched method call (keyed by sender and serial) before the handler
//!   runs, and [`ServingAuth::claim_request`] returns that position;
//! - handlers wait on [`ServingAuth::wait_for_processed`] so every signal
//!   received before their request has been applied before they read the
//!   cache.
//!
//! Because the socket reader broadcasts each received message to every
//! subscription in receive order, the unfiltered stream observes the same
//! ordering as the object server. A separate monitor connection, an
//! `AddMatch` acknowledgement alone, or an unrelated socket can never
//! establish that ordering; only positions taken from this stream do.
//!
//! Cached state is deliberately narrow:
//!
//! - the immutable bus id is fetched once per serving connection and a
//!   failed fetch is retried on a later request;
//! - the selected trusted owner is a receive-ordered history of
//!   `NameOwnerChanged` signals plus a baseline captured at arm time (or a
//!   later live fetch whose reply position is recorded). A request resolves
//!   the owner from state at or before its own receive position; unknown
//!   state fails closed instead of using a possibly newer owner, and once a
//!   later selected-owner transition has been observed the historical owner
//!   is revoked: the request fails closed rather than being authorized from
//!   a stale as-of-request view;
//! - caller UIDs are immutable for the lifetime of a unique bus name, so
//!   they are cached per unique name with a fixed bound and evicted when the
//!   daemon reports the unique name gone.
//!
//! Nothing here is populated unless the service armed this connection
//! through [`arm`]; endpoints not attached by the armed serving path keep
//! doing live queries.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use zbus::MatchRule;
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::{Header, Message, Sequence};

/// Maximum number of distinct callers whose UID is retained.
pub(crate) const UID_CACHE_CAPACITY: usize = 64;
/// Maximum retained selected-owner changes before the oldest observation is
/// folded into the baseline.
const OWNER_HISTORY_CAPACITY: usize = 64;
/// The daemon answers `GetNameOwner` for an unowned well-known name with
/// this error; every other failure leaves the observation unknown.
const NAME_HAS_NO_OWNER: &str = "org.freedesktop.DBus.Error.NameHasNoOwner";

/// Identity of a dispatched method call: sender unique name plus the serial
/// chosen by that sender.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RequestKey {
    sender: String,
    serial: u32,
}

#[derive(Debug)]
enum RequestSlot {
    Ticket {
        id: u64,
        position: Sequence,
    },
    /// Multiple live registrations share this sender/serial. None of them can
    /// be identified safely, so every handler fails closed until all
    /// overlapping registrations are released.
    Ambiguous {
        outstanding: usize,
    },
}

#[derive(Clone, Debug)]
struct OwnerChange {
    position: Sequence,
    owner: Option<String>,
}

#[derive(Clone, Debug)]
struct Baseline {
    position: Sequence,
    owner: Option<String>,
}

#[derive(Debug)]
struct AuthState {
    processed: Sequence,
    closed: bool,
    /// Receive position of our first authenticated `NameOwnerChanged` for the
    /// planner name. Cached authorization is allowed only for request
    /// positions at or after this boundary, and only until terminal loss.
    planner_name_acquired_at: Option<Sequence>,
    bus_id: Option<String>,
    /// Selected-owner state captured before publication (`owner: None`
    /// means the well-known name was unowned).
    baseline: Option<Baseline>,
    /// Selected-owner changes observed on the serving connection, oldest
    /// first.
    owner_changes: VecDeque<OwnerChange>,
    uid: HashMap<String, u32>,
    uid_order: VecDeque<String>,
    uid_epoch: u64,
    /// Senders the daemon reported gone while at least one of their
    /// requests was in flight (a live registration in `requests`).
    /// Keyed to those registrations, never to per-bus churn:
    /// disconnects of senders with nothing in flight record nothing,
    /// and an entry is dropped when the sender's last ticket
    /// releases, so the set is bounded by concurrent callers. A
    /// handler whose registration lagged the disconnect note still
    /// cannot bind: its identity queries then necessarily reach the
    /// daemon after the close was processed and fail.
    disconnect_fenced: HashSet<String>,
    requests: HashMap<RequestKey, RequestSlot>,
    next_request_id: u64,
    waiters: Vec<Waker>,
}

/// Ordered authorization state for one serving bus connection.
#[derive(Debug)]
pub(crate) struct ServingAuth {
    bound_unique: String,
    /// Server GUID of the bus this state was armed on. Unique names are only
    /// unique per bus, so the bus identity is part of the binding.
    bound_server_guid: zbus::OwnedGuid,
    trusted_name: &'static str,
    state: Mutex<AuthState>,
}

/// Registration for one dispatched method call. The registration is removed
/// when this ticket drops: after the handler future completes normally, or
/// immediately if the future is canceled and dropped mid-flight.
#[derive(Debug)]
pub(crate) struct RequestTicket {
    auth: Arc<ServingAuth>,
    key: RequestKey,
    id: u64,
}

impl Drop for RequestTicket {
    fn drop(&mut self) {
        self.auth.release_request(&self.key, self.id);
    }
}

impl ServingAuth {
    fn new(
        bound_unique: String,
        bound_server_guid: zbus::OwnedGuid,
        trusted_name: &'static str,
        bus_id: Option<String>,
        baseline: Option<Baseline>,
    ) -> Self {
        Self {
            bound_unique,
            bound_server_guid,
            trusted_name,
            state: Mutex::new(AuthState {
                processed: Sequence::default(),
                closed: false,
                planner_name_acquired_at: None,
                bus_id,
                baseline,
                owner_changes: VecDeque::new(),
                uid: HashMap::new(),
                uid_order: VecDeque::new(),
                uid_epoch: 0,
                disconnect_fenced: HashSet::new(),
                requests: HashMap::new(),
                next_request_id: 0,
                waiters: Vec::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, AuthState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// True only for the exact serving connection this state was armed on.
    /// Cloned endpoints rebound to another connection therefore fall back to
    /// live queries instead of borrowing another connection's cache.
    pub(crate) fn is_bound_to(&self, connection: &zbus::Connection) -> bool {
        connection.server_guid() == &self.bound_server_guid
            && connection
                .unique_name()
                .is_some_and(|name| name.as_str() == self.bound_unique)
    }

    /// Selected trusted-compositor well-known name.
    pub(crate) fn trusted_name(&self) -> &'static str {
        self.trusted_name
    }

    /// Record a dispatched method call and return its ticket. Called by the
    /// serving interface wrapper before the generated handler future starts,
    /// so the handler is guaranteed to find its own registration. A duplicate
    /// in-flight sender/serial replaces the identifiable slot with an
    /// ambiguity count covering every live registration; none may claim a
    /// receive position until all of them have released.
    pub(crate) fn register_request(self: &Arc<Self>, message: &Message) -> Option<RequestTicket> {
        let sender = message.header().sender()?.to_string();
        let key = RequestKey {
            sender,
            serial: message.header().primary().serial_num().get(),
        };
        let mut state = self.lock();
        state.next_request_id = state.next_request_id.wrapping_add(1);
        let id = state.next_request_id;
        let slot = match state.requests.get(&key) {
            None => RequestSlot::Ticket {
                id,
                position: message.recv_position(),
            },
            Some(RequestSlot::Ticket { .. }) => RequestSlot::Ambiguous { outstanding: 2 },
            Some(RequestSlot::Ambiguous { outstanding }) => RequestSlot::Ambiguous {
                outstanding: outstanding.saturating_add(1),
            },
        };
        state.requests.insert(key.clone(), slot);
        Some(RequestTicket {
            auth: Arc::clone(self),
            key,
            id,
        })
    }

    /// Release one registration. A plain ticket removes its own slot; an
    /// ambiguous slot is only removed once every overlapping registration has
    /// released, so a third registration can never become claimable while an
    /// older handler for the same sender/serial is still alive.
    fn release_request(&self, key: &RequestKey, id: u64) {
        let mut state = self.lock();
        let remove = match state.requests.get_mut(key) {
            Some(RequestSlot::Ticket { id: slot_id, .. }) => *slot_id == id,
            Some(RequestSlot::Ambiguous { outstanding }) => {
                *outstanding = outstanding.saturating_sub(1);
                *outstanding == 0
            }
            None => false,
        };
        if remove {
            state.requests.remove(key);
        }
        // The disconnect fence for this sender is only consulted by
        // handlers holding tickets; once the last one releases it
        // has no reader left.
        if !state.requests.keys().any(|live| live.sender == key.sender) {
            state.disconnect_fenced.remove(&key.sender);
        }
    }

    /// Receive position of the request this handler is serving, or `None`
    /// when the registration is missing or ambiguous (fail closed).
    pub(crate) fn claim_request(&self, header: &Header<'_>) -> Option<Sequence> {
        let sender = header.sender()?;
        let key = RequestKey {
            sender: sender.to_string(),
            serial: header.primary().serial_num().get(),
        };
        match self.lock().requests.get(&key) {
            Some(RequestSlot::Ticket { position, .. }) => Some(*position),
            _ => None,
        }
    }

    /// Future resolving once every message at or before `target` has been
    /// processed. Resolves to `false` if the serving connection ends first.
    pub(crate) fn wait_for_processed(&self, target: Sequence) -> WaitForProcessed<'_> {
        WaitForProcessed { auth: self, target }
    }

    /// Apply one message's auth effects (already done by the caller) and
    /// publish its receive position, waking every request barrier.
    pub(crate) fn mark_processed(&self, position: Sequence) {
        let mut state = self.lock();
        if position > state.processed {
            state.processed = position;
        }
        let waiters = std::mem::take(&mut state.waiters);
        drop(state);
        for waker in waiters {
            waker.wake();
        }
    }

    /// Observe an authenticated `NameOwnerChanged` for the selected trusted
    /// name. Every change supersedes the previous owner immediately.
    pub(crate) fn note_selected_owner_change(&self, position: Sequence, new_owner: Option<&str>) {
        let mut state = self.lock();
        if state
            .baseline
            .as_ref()
            .is_some_and(|baseline| position <= baseline.position)
        {
            // Already reflected in the captured baseline; recording it would
            // let a stale pre-baseline signal win over the newer capture.
            return;
        }
        if state.owner_changes.len() >= OWNER_HISTORY_CAPACITY
            && let Some(dropped) = state.owner_changes.pop_front()
        {
            state.baseline = Some(Baseline {
                position: dropped.position,
                owner: dropped.owner,
            });
        }
        state.owner_changes.push_back(OwnerChange {
            position,
            owner: new_owner.map(ToOwned::to_owned),
        });
    }

    /// Evict state that can no longer belong to a live caller.
    pub(crate) fn note_sender_disconnect(&self, unique_name: &str) {
        let mut state = self.lock();
        state.uid_epoch = state.uid_epoch.wrapping_add(1);
        if state.uid.remove(unique_name).is_some() {
            state.uid_order.retain(|name| name != unique_name);
        }
        if state.requests.keys().any(|live| live.sender == unique_name) {
            state.disconnect_fenced.insert(unique_name.to_owned());
        }
    }

    /// True when the daemon reported this sender gone while one of
    /// its requests was in flight (or the cache is terminal).
    /// Callers binding state to a sender (the capture-pause lease)
    /// check this again at bind time, under the same lock that
    /// serializes the bind against the drainer's bind-time release
    /// hook: the fence is written before that hook consults the
    /// bound state, so a bind either sees the fence and refuses, or
    /// binds first and is released by the hook.
    pub(crate) fn sender_disconnected(&self, sender: &str) -> bool {
        let state = self.lock();
        state.closed || state.disconnect_fenced.contains(sender)
    }

    /// Terminal transition: no further barrier or cached authorization can be
    /// satisfied, even for a position that was already processed.
    pub(crate) fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        let waiters = std::mem::take(&mut state.waiters);
        drop(state);
        for waker in waiters {
            waker.wake();
        }
    }

    /// True once connection or planner-name loss has made the cache terminal.
    pub(crate) fn is_closed(&self) -> bool {
        self.lock().closed
    }

    /// Confirm planner-name activation from the ordered stream. The first
    /// authenticated own-owner signal fixes the receive boundary; a loss
    /// signal cannot race a stored reply-position boundary because
    /// acquisition itself is observed in the same ordered stream.
    pub(crate) fn mark_planner_name_acquired(&self, position: Sequence) {
        let mut state = self.lock();
        if state.planner_name_acquired_at.is_none() {
            state.planner_name_acquired_at = Some(position);
        }
    }

    /// True only for a request received at or after the authenticated
    /// acquisition boundary while the cache is still open. A method sent to
    /// our unique name before acquisition can poll its barrier only after
    /// acquisition was processed; its smaller receive position must still be
    /// refused.
    pub(crate) fn planner_name_acquired_for(&self, target: Sequence) -> bool {
        let state = self.lock();
        !state.closed
            && state
                .planner_name_acquired_at
                .is_some_and(|acquired| target >= acquired)
    }

    pub(crate) fn cached_bus_id(&self) -> Option<String> {
        self.lock().bus_id.clone()
    }

    /// Store the immutable serving bus id, retrying failed fetches later.
    pub(crate) fn store_bus_id(&self, bus_id: &str) {
        let mut state = self.lock();
        if state.bus_id.is_none() {
            state.bus_id = Some(bus_id.to_owned());
        }
    }

    pub(crate) fn baseline_unknown(&self) -> bool {
        self.lock().baseline.is_none()
    }

    /// Record a live observation whose reply position orders it. First
    /// observation wins; later concurrent fetches cannot replace it.
    pub(crate) fn store_baseline(&self, position: Sequence, owner: Option<&str>) {
        let mut state = self.lock();
        if state.baseline.is_none() {
            state.baseline = Some(Baseline {
                position,
                owner: owner.map(ToOwned::to_owned),
            });
        }
    }

    /// Selected owner available to authorize a request received at `target`.
    /// `None` means the state at that position is unknown, or that a selected
    /// trusted-owner transition was observed *after* `target`; either way
    /// authorization fails closed. Observing a later transition revokes the
    /// historical owner's trust even when the request arrived first, so a
    /// superseded owner can never be authorized from a stale cache view.
    /// `Some(None)` means the trusted name was unowned as of `target`.
    /// Changes received before the baseline reply are already reflected in
    /// the baseline and are ignored, so a stale pre-baseline signal can never
    /// override a newer captured state.
    pub(crate) fn owner_at(&self, target: Sequence) -> Option<Option<String>> {
        let state = self.lock();
        if state.closed {
            // Terminal connection or planner-name loss: the final cache read
            // must fail closed even when the request position was processed
            // before the loss was observed.
            return None;
        }
        if state
            .owner_changes
            .iter()
            .any(|change| change.position > target)
        {
            return None;
        }
        let baseline_position = state.baseline.as_ref().map(|baseline| baseline.position);
        if let Some(change) = state.owner_changes.iter().rev().find(|change| {
            change.position <= target
                && baseline_position.is_none_or(|baseline| change.position > baseline)
        }) {
            return Some(change.owner.clone());
        }
        match &state.baseline {
            Some(baseline) if baseline.position <= target => Some(baseline.owner.clone()),
            _ => None,
        }
    }

    pub(crate) fn cached_uid(&self, sender: &str) -> Option<u32> {
        let state = self.lock();
        if state.closed {
            // Terminal loss: cached caller authorization must not outlive it.
            return None;
        }
        state.uid.get(sender).copied()
    }

    pub(crate) fn uid_epoch(&self) -> u64 {
        self.lock().uid_epoch
    }

    /// Store an immutable caller UID unless a disconnect was observed while
    /// the lookup was in flight.
    pub(crate) fn store_uid(&self, sender: &str, uid: u32, epoch: u64) {
        let mut state = self.lock();
        if state.uid_epoch != epoch || state.uid.contains_key(sender) {
            return;
        }
        if state.uid.len() >= UID_CACHE_CAPACITY
            && let Some(oldest) = state.uid_order.pop_front()
        {
            state.uid.remove(&oldest);
        }
        state.uid.insert(sender.to_owned(), uid);
        state.uid_order.push_back(sender.to_owned());
    }
}

/// Barrier future returned by [`ServingAuth::wait_for_processed`].
#[derive(Debug)]
pub(crate) struct WaitForProcessed<'a> {
    auth: &'a ServingAuth,
    target: Sequence,
}

impl Future for WaitForProcessed<'_> {
    type Output = bool;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<bool> {
        let this = self.get_mut();
        let mut state = this.auth.lock();
        // Terminal loss wins over an already published position: a handler
        // must never authorize from a barrier that completed before the loss
        // was observed.
        if state.closed {
            return Poll::Ready(false);
        }
        if state.processed >= this.target {
            return Poll::Ready(true);
        }
        // Registered under the same lock the processing path takes, so a
        // process/close transition cannot be missed between check and sleep.
        state.waiters.push(context.waker().clone());
        Poll::Pending
    }
}

/// Create the ordered observer on the serving connection. The unfiltered
/// iterator is activated here, before the caller issues its first blocking
/// startup RPC, so the caller must start draining the returned iterator
/// immediately. No daemon call happens in this function: making one before
/// the drainer runs could block the socket reader on the bounded stream.
pub(crate) fn arm(
    connection: &Connection,
    trusted_name: &'static str,
) -> zbus::Result<(Arc<ServingAuth>, MessageIterator)> {
    let Some(unique_name) = connection.unique_name() else {
        return Err(zbus::Error::Failure(
            "serving connection has no unique name".to_owned(),
        ));
    };
    let bound_unique = unique_name.to_string();
    let bound_server_guid = connection.inner().server_guid().clone();
    let messages = MessageIterator::from(connection);
    Ok((
        Arc::new(ServingAuth::new(
            bound_unique,
            bound_server_guid,
            trusted_name,
            None,
            None,
        )),
        messages,
    ))
}

/// Register the fixed `NameOwnerChanged` match while the drainer consumes the
/// same ordered stream. Must run after [`arm`] and after the drainer starts.
pub(crate) fn subscribe_owner_changes(connection: &Connection) -> zbus::Result<()> {
    add_owner_changes_match(connection)
}

/// Capture the immutable bus id and selected-owner baseline while the drainer
/// consumes the ordered stream. A failed lookup leaves the matching state
/// unknown: the immutable id is retried by a later request, and the owner is
/// retried only when no observed change already covers the request. Signals
/// received before the baseline reply are ordered against it by position, so
/// this cannot overwrite a newer observation or resurrect a pre-baseline one.
pub(crate) fn capture_startup_state(connection: &Connection, auth: &ServingAuth) {
    if let Some(bus_id) = query_bus_id_blocking(connection) {
        auth.store_bus_id(&bus_id);
    }
    if let Ok((position, owner)) = query_name_owner_blocking(connection, auth.trusted_name()) {
        auth.store_baseline(position, owner.as_deref());
    }
}

/// Fixed `NameOwnerChanged` subscription used by the serving connection.
pub(crate) fn owner_changes_match_rule() -> zbus::Result<MatchRule<'static>> {
    Ok(MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .build())
}

fn add_owner_changes_match(connection: &Connection) -> zbus::Result<()> {
    connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "AddMatch",
            &(owner_changes_match_rule()?.to_string(),),
        )
        .map(|_| ())
}

fn query_bus_id_blocking(connection: &Connection) -> Option<String> {
    let reply = connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetId",
            &(),
        )
        .ok()?;
    reply.body().deserialize::<String>().ok()
}

fn query_name_owner_blocking(
    connection: &Connection,
    name: &str,
) -> zbus::Result<(Sequence, Option<String>)> {
    decode_name_owner(connection.call_method(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        Some("org.freedesktop.DBus"),
        "GetNameOwner",
        &(name,),
    ))
}

/// Live selected-owner lookup on the serving connection. The reply's receive
/// position is returned so the observation can be ordered against requests.
pub(crate) async fn query_name_owner(
    connection: &zbus::Connection,
    name: &str,
) -> zbus::Result<(Sequence, Option<String>)> {
    decode_name_owner(
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetNameOwner",
                &(name,),
            )
            .await,
    )
}

fn decode_name_owner(reply: zbus::Result<Message>) -> zbus::Result<(Sequence, Option<String>)> {
    match reply {
        Ok(message) => {
            let position = message.recv_position();
            let owner: String = message.body().deserialize()?;
            Ok((position, Some(owner)))
        }
        Err(zbus::Error::MethodError(name, _, message)) if name.as_str() == NAME_HAS_NO_OWNER => {
            Ok((message.recv_position(), None))
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::num::NonZeroU32;

    fn serving_auth() -> Arc<ServingAuth> {
        Arc::new(ServingAuth::new(
            ":1.42".to_owned(),
            zbus::Guid::from_static_str("0123456789abcdef0123456789abcdef")
                .expect("static guid")
                .to_owned()
                .into(),
            "org.kde.KWin",
            None,
            None,
        ))
    }

    fn method_call(sender: &str, serial: u32) -> Message {
        Message::method_call("/com/omnitiler/Planner", "DescribeWorld")
            .expect("method call")
            .sender(sender)
            .expect("sender")
            .serial(NonZeroU32::new(serial).expect("nonzero serial"))
            .build(&("{}",))
            .expect("message")
    }

    #[test]
    fn request_ticket_is_claimed_then_released_on_drop() {
        let auth = serving_auth();
        let message = method_call(":1.7", 9);
        let ticket = auth.register_request(&message).expect("ticket");
        assert_eq!(
            auth.claim_request(&message.header()),
            Some(Sequence::default())
        );
        drop(ticket);
        assert_eq!(auth.claim_request(&message.header()), None);
    }

    #[test]
    fn duplicate_in_flight_serial_is_ambiguous_and_fails_closed() {
        let auth = serving_auth();
        let first = method_call(":1.7", 3);
        let second = method_call(":1.7", 3);
        let first_ticket = auth.register_request(&first).expect("first ticket");
        let second_ticket = auth.register_request(&second).expect("second ticket");
        assert_eq!(auth.claim_request(&first.header()), None);
        assert_eq!(auth.claim_request(&second.header()), None);
        drop(first_ticket);
        drop(second_ticket);
        assert_eq!(auth.claim_request(&first.header()), None);
    }

    #[test]
    fn ambiguity_survives_a_third_registration_until_all_tickets_release() {
        let auth = serving_auth();
        let first = method_call(":1.7", 3);
        let second = method_call(":1.7", 3);
        let third = method_call(":1.7", 3);
        let first_ticket = auth.register_request(&first).expect("first ticket");
        let second_ticket = auth.register_request(&second).expect("second ticket");
        let third_ticket = auth.register_request(&third).expect("third ticket");
        for message in [&first, &second, &third] {
            assert_eq!(
                auth.claim_request(&message.header()),
                None,
                "every overlapping registration stays unclaimable"
            );
        }
        drop(first_ticket);
        assert_eq!(
            auth.claim_request(&first.header()),
            None,
            "two live registrations keep the slot ambiguous"
        );
        drop(second_ticket);
        assert_eq!(
            auth.claim_request(&first.header()),
            None,
            "the third live registration keeps the slot ambiguous"
        );
        drop(third_ticket);

        let fourth = method_call(":1.7", 3);
        let fourth_ticket = auth.register_request(&fourth).expect("fresh ticket");
        assert_eq!(
            auth.claim_request(&fourth.header()),
            Some(Sequence::default()),
            "a fresh registration is identifiable once every older one released"
        );
        drop(fourth_ticket);
        assert_eq!(auth.claim_request(&fourth.header()), None);
    }

    #[test]
    fn uid_cache_is_bounded_and_disconnect_evicts() {
        let auth = serving_auth();
        let epoch = auth.uid_epoch();
        auth.store_uid(":1.7", 1000, epoch);
        assert_eq!(auth.cached_uid(":1.7"), Some(1000));
        auth.note_sender_disconnect(":1.7");
        assert_eq!(auth.cached_uid(":1.7"), None);
        let epoch = auth.uid_epoch();
        for index in 0..(UID_CACHE_CAPACITY as u32 + 8) {
            auth.store_uid(&format!(":1.{index}"), index, epoch);
        }
        assert_eq!(
            auth.lock().uid.len(),
            UID_CACHE_CAPACITY,
            "cache stays bounded"
        );
        assert_eq!(
            auth.cached_uid(":1.0"),
            None,
            "oldest entries are evicted first"
        );
    }

    #[test]
    fn capture_pause_disconnect_fence_keys_to_in_flight_tickets() {
        let auth = serving_auth();
        // Churn with nothing in flight records no fence.
        auth.note_sender_disconnect(":1.7");
        assert!(!auth.sender_disconnected(":1.7"));

        // A disconnect while a ticket is live fences exactly that
        // sender, until its last ticket releases.
        let first = method_call(":1.9", 3);
        let first_ticket = auth.register_request(&first).expect("first ticket");
        let second = method_call(":1.9", 4);
        let second_ticket = auth.register_request(&second).expect("second ticket");
        auth.note_sender_disconnect(":1.9");
        assert!(auth.sender_disconnected(":1.9"));
        assert!(!auth.sender_disconnected(":1.8"));
        drop(first_ticket);
        assert!(
            auth.sender_disconnected(":1.9"),
            "a remaining live ticket keeps the fence"
        );
        drop(second_ticket);
        assert!(
            !auth.sender_disconnected(":1.9"),
            "last ticket release drops the fence"
        );
        assert!(auth.lock().disconnect_fenced.is_empty());
    }

    #[test]
    fn in_flight_uid_store_after_disconnect_is_dropped() {
        let auth = serving_auth();
        let epoch = auth.uid_epoch();
        auth.note_sender_disconnect(":1.9");
        auth.store_uid(":1.9", 1000, epoch);
        assert_eq!(auth.cached_uid(":1.9"), None);
    }

    #[test]
    fn barrier_waits_for_receive_position_and_fails_closed_on_close() {
        let bus = crate::test_private_bus::PrivateBus::start();
        let connection = bus.session();
        let (auth, _messages) = arm(&connection, "org.kde.KWin").expect("arm observer");
        let reply = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .expect("read a real receive position");
        let target = reply.recv_position();
        assert!(
            target > Sequence::default(),
            "a received message must carry a nonzero position"
        );

        auth.mark_processed(target);
        assert!(
            async_io::block_on(auth.wait_for_processed(target)),
            "the published position satisfies the barrier while open"
        );
        let later = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .expect("later position")
            .recv_position();
        assert!(later > target, "positions must advance in receive order");

        let closing = Arc::clone(&auth);
        let closer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            closing.close();
        });
        assert!(
            !async_io::block_on(auth.wait_for_processed(later)),
            "close before the later position is processed must fail the barrier"
        );
        closer.join().expect("join closer");

        auth.mark_processed(later);
        assert!(
            !async_io::block_on(auth.wait_for_processed(target)),
            "a closed barrier must refuse an already processed position"
        );
        assert!(
            !async_io::block_on(auth.wait_for_processed(later)),
            "a closed barrier must refuse a position processed after the loss"
        );
    }

    #[test]
    fn cache_reads_and_activation_fail_closed_after_terminal_loss() {
        let auth = serving_auth();
        let epoch = auth.uid_epoch();
        auth.store_uid(":1.7", 1000, epoch);
        auth.note_selected_owner_change(Sequence::default(), Some(":1.5"));
        assert_eq!(auth.cached_uid(":1.7"), Some(1000));
        assert_eq!(
            auth.owner_at(Sequence::default()),
            Some(Some(":1.5".to_owned()))
        );
        assert!(
            !auth.planner_name_acquired_for(Sequence::default()),
            "activation is unconfirmed until the ordered stream observes it"
        );

        auth.close();
        assert_eq!(
            auth.cached_uid(":1.7"),
            None,
            "cached caller authorization must not outlive terminal loss"
        );
        assert_eq!(
            auth.owner_at(Sequence::default()),
            None,
            "the owner cache must not authorize after terminal loss"
        );
    }

    #[test]
    fn acquisition_position_rejects_pre_acquisition_request_evaluated_later() {
        let bus = crate::test_private_bus::PrivateBus::start();
        let connection = bus.session();
        let acquisition = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .expect("acquisition signal carries a real receive position")
            .recv_position();
        assert!(
            acquisition > Sequence::default(),
            "a real received message has a nonzero position"
        );

        let auth = serving_auth();
        auth.mark_planner_name_acquired(acquisition);
        // Simulate a request queued before the boundary whose barrier only
        // polls after acquisition was processed. The gate must use the saved
        // position, not "activation has been observed".
        auth.mark_processed(acquisition);
        assert!(
            !auth.planner_name_acquired_for(Sequence::default()),
            "a pre-acquisition request must stay rejected even when evaluated later"
        );
        assert!(
            auth.planner_name_acquired_for(acquisition),
            "a request at or after the boundary may authorize"
        );

        auth.close();
        assert!(
            !auth.planner_name_acquired_for(acquisition),
            "terminal loss revokes activation even at a covered position"
        );
    }

    #[test]
    fn owner_revocation_rejects_historical_owner_after_observed_transition() {
        let bus = crate::test_private_bus::PrivateBus::start();
        let connection = bus.session();
        let (auth, _messages) = arm(&connection, "org.kde.KWin").expect("arm observer");
        let first = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .expect("first position")
            .recv_position();
        let second = connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "GetId",
                &(),
            )
            .expect("second position")
            .recv_position();
        assert!(second > first, "positions must advance in receive order");

        auth.store_baseline(first, Some(":1.5"));
        auth.note_selected_owner_change(second, Some(":1.9"));
        assert_eq!(
            auth.owner_at(first),
            None,
            "observing a later transition revokes the historical owner instead of \
             authorizing it from a stale view"
        );
        assert_eq!(
            auth.owner_at(second),
            Some(Some(":1.9".to_owned())),
            "the current owner authorizes at and after its transition position"
        );
    }

    #[test]
    fn owner_history_supersedes_baseline_and_unknown_fails_closed() {
        let position = Sequence::default();
        let observed = serving_auth();
        assert_eq!(
            observed.owner_at(position),
            None,
            "unknown before any observation"
        );
        observed.note_selected_owner_change(position, None);
        assert_eq!(
            observed.owner_at(position),
            Some(None),
            "an observed unowned state is known"
        );

        let baselined = serving_auth();
        baselined.store_baseline(position, Some(":1.7"));
        baselined.note_selected_owner_change(position, Some(":1.9"));
        assert_eq!(
            baselined.owner_at(position),
            Some(Some(":1.7".to_owned())),
            "a change received before the baseline is already reflected in it"
        );
    }

    #[test]
    fn bus_id_is_stored_once() {
        let auth = serving_auth();
        assert_eq!(auth.cached_bus_id(), None);
        auth.store_bus_id("first");
        auth.store_bus_id("second");
        assert_eq!(auth.cached_bus_id().as_deref(), Some("first"));
    }
}
