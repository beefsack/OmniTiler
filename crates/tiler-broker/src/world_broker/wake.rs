//! Bounded wake epoch and the single parked server waiter.
//!
//! The epoch advances only on a newly queued command or an actual head
//! drain. The reply cursor advances only on a delivered wake, so a lease
//! expiry or lost reply re-armed with the old cursor never skips work.

use super::WorldBroker;
use super::state::BrokerError;
use super::summary::{BrokerCall, BrokerCallSummary, BrokerOutcome, BrokerRoute};

/// Single parked server waiter. `waker` wakes the parked service task when
/// queued work (or a superseding waiter) completes it; tests park without
/// one and collect through `take_wait_ready` instead. Crate-visible for the
/// poison-handoff seam in [`crate::world_service`].
#[derive(Debug)]
pub(crate) struct BrokerWaiter {
    nonce: String,
    cursor: u64,
    waker: Option<std::task::Waker>,
}

impl WorldBroker {
    /// Advance the wake event epoch. Counter exhaustion rotates like every
    /// other broker sequence (the caller fails closed; issuers
    /// re-discover).
    pub(super) fn take_wake_epoch(&mut self) -> Result<u64, BrokerError> {
        let epoch = self.wake_epoch.checked_add(1).ok_or(BrokerError::Rotate)?;
        self.wake_epoch = epoch;
        Ok(epoch)
    }

    /// Complete the parked waiter when its cursor is behind the epoch and
    /// work is still pending. The reply cursor is the epoch itself, so it
    /// only advances on a delivered wake; a lease expiry stores no reply
    /// and a lost reply re-uses the old cursor. No work pending means no
    /// wake even past the epoch (a drained queue leaves nothing to
    /// drain).
    pub(super) fn complete_waiter_if_work(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let Some(waiter) = self.waiter.take() else {
            return;
        };
        if self.wake_epoch <= waiter.cursor {
            self.waiter = Some(waiter);
            return;
        }
        let reply = BrokerCall::new(
            self.wait_wake_body(),
            BrokerCallSummary::new(
                BrokerRoute::Wait,
                BrokerOutcome::Wake,
                self.generation_token.clone(),
            )
            .with_cursor(self.wake_epoch),
        );
        self.wait_ready = Some((waiter.nonce.clone(), reply));
        if let Some(waker) = waiter.waker {
            waker.wake();
        }
    }

    /// Evaluate one wait registration: bind the serving generation and the
    /// discovery-bound producer lifetime, answer immediately when the epoch
    /// advanced past the cursor with work pending, or park. `Err` is an
    /// in-band rejection body (stale generation or unknown lifetime).
    pub fn wait_immediate(
        &mut self,
        lifetime: &str,
        generation: &str,
        cursor: u64,
    ) -> Result<Option<String>, String> {
        self.wait_immediate_call(lifetime, generation, cursor)
            .map_or(Ok(None), |call| {
                if call.summary.outcome == BrokerOutcome::Rejected {
                    Err(call.body)
                } else {
                    Ok(Some(call.body))
                }
            })
    }

    /// Typed registration evaluation: `None` parks; an immediate wake or
    /// in-band rejection carries the exact wait metadata.
    pub fn wait_immediate_call(
        &mut self,
        lifetime: &str,
        generation: &str,
        cursor: u64,
    ) -> Option<BrokerCall> {
        if generation != self.generation() {
            return Some(self.wait_rejection_call("generation-mismatch", "generation mismatch"));
        }
        if self.capture_lifetime.as_deref() != Some(lifetime) {
            return Some(self.wait_rejection_call("unknown-adapter", "unknown adapter"));
        }
        if self.phase_blocked() {
            return Some(self.wait_rejection_call(
                super::KIND_LIFECYCLE_UNAVAILABLE,
                super::MSG_LIFECYCLE_UNAVAILABLE,
            ));
        }
        if self.wake_epoch > cursor && !self.pending.is_empty() {
            let summary = BrokerCallSummary::new(
                BrokerRoute::Wait,
                BrokerOutcome::Wake,
                self.generation_token.clone(),
            )
            .with_cursor(self.wake_epoch);
            return Some(BrokerCall::new(self.wait_wake_body(), summary));
        }
        None
    }

    /// Park one waiter, superseding any parked one: the previous waker
    /// fires so its call answers superseded instead of hanging. Call only
    /// after `wait_immediate` returned `Ok(None)` under the same lock.
    /// Tests park with `None` and collect through `take_wait_ready`. A
    /// stale uncollected ready under a different nonce is dropped here so
    /// the single bounded slot never wedges on an orphaned reply.
    pub fn wait_park(&mut self, nonce: &str, cursor: u64, waker: Option<std::task::Waker>) {
        if self
            .wait_ready
            .as_ref()
            .is_some_and(|(ready_nonce, _)| ready_nonce != nonce)
        {
            self.wait_ready = None;
        }
        if let Some(previous) = self.waiter.replace(BrokerWaiter {
            nonce: nonce.to_owned(),
            cursor,
            waker,
        }) && let Some(waker) = previous.waker
        {
            waker.wake();
        }
    }

    /// Finish the parked waiter with an already-built reply (lifecycle
    /// retirement): the reply is stored under the waiter's nonce and
    /// its waker fires, so the parked call completes immediately
    /// instead of sleeping out its lease.
    pub(super) fn finish_parked_waiter_with(&mut self, reply: BrokerCall) {
        if let Some(waiter) = self.waiter.take() {
            self.wait_ready = Some((waiter.nonce.clone(), reply));
            if let Some(waker) = waiter.waker {
                waker.wake();
            }
        }
    }

    /// Take the parked waiter for a rotation/poison handoff. The caller
    /// replaces the broker first, then completes the waiter against the
    /// fresh generation so it wakes immediately instead of sleeping out
    /// its lease.
    pub(crate) fn take_parked_waiter(&mut self) -> Option<BrokerWaiter> {
        self.waiter.take()
    }

    /// Complete a displaced waiter against this (fresh) broker: store a
    /// generation-mismatch reply under its nonce and wake it immediately.
    /// A stale generation answers mismatch, never superseded.
    pub(crate) fn complete_displaced(&mut self, waiter: BrokerWaiter) {
        let reply = self.wait_rejection_call("generation-mismatch", "generation mismatch");
        self.wait_ready = Some((waiter.nonce.clone(), reply));
        if let Some(waker) = waiter.waker {
            waker.wake();
        }
    }

    /// Collect the delivered wake reply for exactly this waiter nonce.
    pub fn take_wait_ready(&mut self, nonce: &str) -> Option<String> {
        self.take_wait_ready_call(nonce).map(|call| call.body)
    }

    /// Typed collection of the delivered wake reply for exactly this nonce.
    pub fn take_wait_ready_call(&mut self, nonce: &str) -> Option<BrokerCall> {
        match &self.wait_ready {
            Some((ready_nonce, _)) if ready_nonce == nonce => {
                self.wait_ready.take().map(|(_, reply)| reply)
            }
            _ => None,
        }
    }

    /// Typed wait rejection for a stale generation or unknown lifetime.
    pub fn wait_rejection_call(&self, kind: &str, message: &str) -> BrokerCall {
        self.route_error_call(BrokerRoute::Wait, kind, message)
    }

    /// Typed superseded result for a waiter replaced by a newer registration.
    #[must_use]
    pub fn wait_superseded_call(&self) -> BrokerCall {
        BrokerCall::new(
            self.wait_superseded_body(),
            BrokerCallSummary::new(
                BrokerRoute::Wait,
                BrokerOutcome::Superseded,
                self.generation_token.clone(),
            ),
        )
    }

    /// Typed idle-lease result with the unchanged cursor.
    #[must_use]
    pub fn wait_lease_call(&self, cursor: u64) -> BrokerCall {
        BrokerCall::new(
            self.wait_lease_body(cursor),
            BrokerCallSummary::new(
                BrokerRoute::Wait,
                BrokerOutcome::Lease,
                self.generation_token.clone(),
            )
            .with_cursor(cursor),
        )
    }

    /// Current parked waiter nonce, if any.
    #[must_use]
    pub fn waiter_nonce(&self) -> Option<&str> {
        self.waiter.as_ref().map(|waiter| waiter.nonce.as_str())
    }

    /// Expire one parked waiter at the server lease: removes it only when
    /// the nonce still owns the slot and returns its unchanged cursor, so
    /// the lease reply can never consume unseen work.
    pub fn expire_wait(&mut self, nonce: &str) -> Option<u64> {
        if self
            .waiter
            .as_ref()
            .is_some_and(|waiter| waiter.nonce == nonce)
        {
            let waiter = self.waiter.take().expect("waiter is present");
            return Some(waiter.cursor);
        }
        None
    }

    /// Immediate wake body: the cursor is the current epoch (pending work
    /// is already established by the caller).
    fn wait_wake_body(&self) -> String {
        format!(
            "{{\"v\":4,\"outcome\":\"wake\",\"gen\":\"{}\",\"cursor\":\"{}\"}}",
            self.generation(),
            self.wake_epoch
        )
    }

    /// Idle lease body: the cursor is unchanged, so re-arming with it can
    /// never skip unseen work.
    #[must_use]
    pub fn wait_lease_body(&self, cursor: u64) -> String {
        format!(
            "{{\"v\":4,\"outcome\":\"lease\",\"gen\":\"{}\",\"cursor\":\"{cursor}\"}}",
            self.generation()
        )
    }

    /// Superseded body for a waiter replaced by a newer registration.
    #[must_use]
    pub fn wait_superseded_body(&self) -> String {
        format!(
            "{{\"v\":4,\"outcome\":\"superseded\",\"gen\":\"{}\"}}",
            self.generation()
        )
    }
}
