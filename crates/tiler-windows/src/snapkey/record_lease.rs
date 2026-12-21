#![forbid(unsafe_code)]
//! Fail-open capture-pause lease core (`S1` v1, settings architecture
//! 3.1): one armed lease at a time, bound to a verified client pid and
//! a nonzero lease id, with a bounded TTL.
//!
//! Concurrency discipline (the callback is lock-free; owners are
//! serialized):
//!
//! * Lease fields (`lease_id`, `client_pid`, `deadline_ms`,
//!   `generation`) are written only by owner threads holding the
//!   writer lock, bracketed by a version counter (odd = write in
//!   progress, even = stable). [`CaptureLease::snapshot`] is a
//!   seqlock read: it returns either a coherent tuple observed
//!   between two equal even versions, or the unarmed fail-open
//!   sentinel when the versions disagree — never a torn mix of a
//!   dying lease and its successor, and it never spins or locks.
//! * Every owner mutation (`arm` / `renew` / `release` /
//!   `release_any` / `release_if_current`) takes the writer lock and
//!   re-reads the current fields inside it, so each operation —
//!   including the exact-generation release — is linearized: a
//!   releaser holding a stale `(lease_id, generation)` pair can
//!   never clear a successor lease armed after its stamp.
//! * The single outstanding raw chord lives in [`RecordSlot`] tagged
//!   with the lease generation captured at the hook event. The
//!   deposit rechecks the coherent generation only after reserving
//!   the write ([`CaptureLease::push_from_callback`] passes the
//!   check as a closure into [`RecordSlot::push`]): a callback that
//!   snapshotted lease A but deposits after A ended and B armed
//!   aborts its reservation back to `EMPTY`, and publication is a
//!   CAS (`WRITING -> FULL`, or `RETIRING -> EMPTY` when retirement
//!   intervened) — so no key can ever be stamped with B's
//!   generation at take time. The claim reads the tag only after
//!   acquiring `FULL -> TAKING`, closing clear/reuse ABA; a
//!   stale-tagged key that somehow reached `FULL` is retired
//!   unclaimed by the next take and never delivered.
//! * Retirement never waits: clearing a slot whose callback is
//!   mid-write marks it `RETIRING` and returns at once (if the
//!   publish won that CAS race, the clear loops and retires the
//!   `FULL` it landed), and clearing a claimed slot leaves the
//!   release to the claim's drop. No owner or disconnect path can
//!   block behind a descheduled hook thread.
//!
//! Delivery is an RAII claim ([`CaptureClaim`]): taking a key moves
//! the slot to `TAKING` and the slot stays occupied until the claim
//! is finished or dropped, so a blocked/slow pipe cannot accumulate
//! a second pending chord behind the first — refused deposits fall
//! back to manual entry. The owner translates off-hook, revalidates
//! ([`CaptureLease::delivery_valid`]) immediately before sending,
//! then finishes the claim (drop also finishes), which frees the
//! slot for the next chord. TTL expiry is evaluated lazily at each
//! decision point; no timer ever runs.

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// Callback-readable lease snapshot: plain scalars copied from the
/// lease atomics under a version-validated read. `live` is
/// precomputed by the caller against its clock read (the snapshot
/// stores the deadline, never a boolean that could go stale between
/// arm and callback).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureLeaseSnapshot {
    pub lease_id: u64,
    pub client_pid: u32,
    /// Monotonic deadline in the caller's clock domain (milliseconds
    /// since an arbitrary monotonic origin, e.g. `GetTickCount` or an
    /// `Instant` epoch the owner chooses consistently). `0` means no
    /// lease was ever armed.
    pub deadline_ms: u64,
    pub generation: u64,
}

impl CaptureLeaseSnapshot {
    /// The unarmed fail-open sentinel: a torn or mid-write read, or an
    /// idle lease with no generation yet. Never live at any clock
    /// read, and its `0` generation can never match a real deposit.
    pub const UNARMED: Self = Self {
        lease_id: 0,
        client_pid: 0,
        deadline_ms: 0,
        generation: 0,
    };

    /// Whether a lease is armed and unexpired at `now_ms` in the same
    /// clock domain as [`CaptureLeaseSnapshot::deadline_ms`]. The
    /// deadline is exclusive: an event exactly at the deadline is
    /// already expired (fail-open).
    #[must_use]
    pub const fn live_at(&self, now_ms: u64) -> bool {
        self.lease_id != 0 && now_ms < self.deadline_ms
    }

    /// The lease id as the typed wire scalar, when armed.
    #[must_use]
    pub const fn lease_id(&self) -> Option<NonZeroU64> {
        NonZeroU64::new(self.lease_id)
    }
}

/// Refusal of an arm/renew/release, mirroring the closed `S1` error
/// kinds the pipe server maps onto the wire: `Busy` (a live lease is
/// held by another id/pid), `StaleLease` (the named lease is not the
/// current one, or has already expired), `InvalidArgument` (zero
/// lease id, zero pid, or a TTL outside the accepted range).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureLeaseError {
    Busy,
    StaleLease,
    InvalidArgument,
}

/// Accepted TTL bounds, mirroring `S1` (`ttl_ms` in `1..=10000`).
pub const MIN_TTL_MS: u32 = 1;
pub const MAX_TTL_MS: u32 = 10_000;

/// One raw relayed key press as captured in the callback: plain scalars
/// only (scan code / VK / extended flag plus the tracked modifier
/// level and the foreground keyboard layout captured at the event).
/// Layout translation (`base_char`) happens off-hook from these.
/// Every field is preserved at full width (scan/VK are `u32`, layout
/// is the full `u64` HKL scalar): the single slot stores the fields
/// directly, so nothing is ever packed, truncated, or saturated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawRecordedKey {
    pub scan_code: u32,
    pub vk_code: u32,
    pub extended: bool,
    pub modifiers_super: bool,
    pub modifiers_ctrl: bool,
    pub modifiers_alt: bool,
    pub modifiers_shift: bool,
    /// Foreground thread keyboard layout (`HKL`) captured in the
    /// callback as an opaque scalar; `0` when unreadable. Consumed
    /// off-hook by the translation step, never logged.
    pub layout: u64,
}

/// Slot states. The callback transitions `EMPTY -> WRITING` with one
/// CAS, stores payload + generation tag, then publishes `FULL`;
/// retirement during the write marks `RETIRING` (the callback's
/// publish still lands `FULL`, and the generation tag makes the
/// stale key undeliverable — the next take retires it unclaimed).
/// The owner transitions `FULL -> TAKING` with one CAS to claim the
/// key; the claim's finish/drop returns `TAKING -> EMPTY`.
const SLOT_EMPTY: u8 = 0;
const SLOT_WRITING: u8 = 1;
const SLOT_FULL: u8 = 2;
const SLOT_TAKING: u8 = 3;
const SLOT_RETIRING: u8 = 4;

/// Bounded CAS attempts for every slot transition. The callback and
/// the owner each perform a handful of plain stores between the CAS
/// that opens a state and the one that closes it, so a small bound
/// always resolves against a live peer — and no path ever waits on
/// a peer's progress: a lost race is a refusal, a retire-to-later,
/// or a stale key retired by the next take.
const SLOT_ATTEMPTS: usize = 4;

/// The single outstanding raw-chord slot between the hook callback
/// and the owner, tagged with the depositing lease generation.
///
/// The recorder proposes one shortcut at a time, so one outstanding
/// slot is the whole capacity: it keeps a slow control pipe from
/// ever blocking the hook callback, the owner, or the UI, and it
/// keeps the daemon from accumulating key data while a delivery is
/// in flight. A chord arriving while the slot is occupied — deposit
/// in flight, key awaiting delivery, or delivery claimed but not
/// yet finished — is not relayed (manual entry
/// is the fallback) and the callback never allocates, locks, or
/// waits.
///
/// Retirement is explicit and total: finishing/dropping the RAII
/// delivery claim frees the slot, and every lease end (release,
/// capture-pause end, connection drop, arm-over-expired) retires
/// whatever is outstanding without waiting, so no recorded key can
/// outlive the lease generation that captured it.
pub struct RecordSlot {
    state: AtomicU8,
    /// Lease generation captured at the hook event that deposited
    /// the current payload (`0` = never tagged / free).
    generation_tag: AtomicU64,
    scan_code: AtomicU32,
    vk_code: AtomicU32,
    layout: AtomicU64,
    /// extended | super<<1 | ctrl<<2 | alt<<3 | shift<<4.
    flags: AtomicU8,
}

impl Default for RecordSlot {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordSlot {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(SLOT_EMPTY),
            generation_tag: AtomicU64::new(0),
            scan_code: AtomicU32::new(0),
            vk_code: AtomicU32::new(0),
            layout: AtomicU64::new(0),
            flags: AtomicU8::new(0),
        }
    }

    /// Deposit one raw key tagged with its event-time lease
    /// generation (callback side). Returns false at once when the
    /// generation is `0` or a key is already outstanding (mid-write,
    /// awaiting delivery, or claimed) — the caller falls back to
    /// manual entry. Never blocks, allocates, or waits: one CAS
    /// reserves the write, `recheck` re-validates the depositing
    /// lease *after* the reservation (so a lease end + re-arm that
    /// raced ahead of the reservation is already visible and a
    /// concurrent clear marks `RETIRING` for the publish step), the
    /// payload stores fill, and [`Self::publish`] closes — landing
    /// the key `FULL` only if no retirement intervened.
    pub fn push(
        &self,
        key: RawRecordedKey,
        generation_tag: u64,
        recheck: impl FnOnce() -> bool,
    ) -> bool {
        if generation_tag == 0 {
            return false;
        }
        if self
            .state
            .compare_exchange(
                SLOT_EMPTY,
                SLOT_WRITING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return false;
        }
        if !recheck() {
            self.abort_write();
            return false;
        }
        self.scan_code.store(key.scan_code, Ordering::Relaxed);
        self.vk_code.store(key.vk_code, Ordering::Relaxed);
        self.layout.store(key.layout, Ordering::Relaxed);
        self.flags.store(
            (key.extended as u8)
                | ((key.modifiers_super as u8) << 1)
                | ((key.modifiers_ctrl as u8) << 2)
                | ((key.modifiers_alt as u8) << 3)
                | ((key.modifiers_shift as u8) << 4),
            Ordering::Relaxed,
        );
        self.generation_tag.store(generation_tag, Ordering::Relaxed);
        self.publish()
    }

    /// Close a reserved write (callback side, after the payload
    /// stores): `WRITING -> FULL` by CAS. If retirement marked the
    /// slot `RETIRING` meanwhile, the CAS fails and the write
    /// resolves `RETIRING -> EMPTY` instead — a retired deposit can
    /// never produce a `FULL` key after its lease ended, with or
    /// without an active reader. Returns whether the key landed
    /// `FULL`. Bounded; never waits.
    fn publish(&self) -> bool {
        for _ in 0..SLOT_ATTEMPTS {
            match self.state.load(Ordering::Acquire) {
                SLOT_WRITING => {
                    if self
                        .state
                        .compare_exchange(
                            SLOT_WRITING,
                            SLOT_FULL,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        return true;
                    }
                }
                SLOT_RETIRING => {
                    let _ = self.state.compare_exchange(
                        SLOT_RETIRING,
                        SLOT_EMPTY,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    );
                    return false;
                }
                _ => return false,
            }
        }
        false
    }

    /// Abandon a reserved write whose post-reservation recheck
    /// failed: resolve `WRITING` (or a concurrent `RETIRING` mark)
    /// back to `EMPTY` so the slot is reusable at once. Bounded.
    fn abort_write(&self) {
        for _ in 0..SLOT_ATTEMPTS {
            match self.state.load(Ordering::Acquire) {
                SLOT_WRITING => {
                    if self
                        .state
                        .compare_exchange(
                            SLOT_WRITING,
                            SLOT_EMPTY,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        return;
                    }
                }
                SLOT_RETIRING => {
                    if self
                        .state
                        .compare_exchange(
                            SLOT_RETIRING,
                            SLOT_EMPTY,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        return;
                    }
                }
                _ => return,
            }
        }
    }

    /// Claim the outstanding key for delivery (owner side) when it
    /// was deposited under `expected_generation`; the slot stays
    /// `TAKING` (occupied) until [`Self::release_claim`]. A `FULL`
    /// key tagged with any other generation is retired unclaimed
    /// (bounded) and the take retries the now-free slot once — a
    /// stale key is never handed out stamped with the current
    /// generation. `None` when empty, mid-write, already claimed,
    /// or retiring (the delivery wake re-checks on the next signal).
    pub fn claim(&self, expected_generation: u64) -> Option<(u64, RawRecordedKey)> {
        for _ in 0..SLOT_ATTEMPTS {
            match self.state.load(Ordering::Acquire) {
                SLOT_FULL => {
                    if self
                        .state
                        .compare_exchange(
                            SLOT_FULL,
                            SLOT_TAKING,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_err()
                    {
                        continue;
                    }
                    // The tag is read only AFTER acquiring the slot:
                    // while `TAKING`, no pusher (needs `EMPTY`) or
                    // clearer (leaves `TAKING`) can modify payload or
                    // tag, so a clear/reuse ABA cycle between a
                    // pre-CAS tag read and the CAS can never stamp a
                    // successor payload with this claim's generation.
                    let tag = self.generation_tag.load(Ordering::Relaxed);
                    if tag != expected_generation {
                        // Stale-generation key: retire it right here
                        // and retry — it must never deliver.
                        self.state.store(SLOT_EMPTY, Ordering::Release);
                        continue;
                    }
                    let flags = self.flags.load(Ordering::Relaxed);
                    let key = RawRecordedKey {
                        scan_code: self.scan_code.load(Ordering::Relaxed),
                        vk_code: self.vk_code.load(Ordering::Relaxed),
                        extended: flags & 1 != 0,
                        modifiers_super: flags & 0b10 != 0,
                        modifiers_ctrl: flags & 0b100 != 0,
                        modifiers_alt: flags & 0b1000 != 0,
                        modifiers_shift: flags & 0b1_0000 != 0,
                        layout: self.layout.load(Ordering::Relaxed),
                    };
                    return Some((tag, key));
                }
                SLOT_EMPTY => return None,
                _ => return None,
            }
        }
        None
    }

    /// Free a claimed slot (claim finish/drop). Only releases the
    /// slot while it is still `TAKING` under the claim's own tag, so
    /// a late finish can never free a successor deposit. Bounded;
    /// never waits on the callback.
    pub fn release_claim(&self, generation_tag: u64) {
        for _ in 0..SLOT_ATTEMPTS {
            if self.state.load(Ordering::Acquire) != SLOT_TAKING {
                return;
            }
            if self.generation_tag.load(Ordering::Relaxed) != generation_tag {
                return;
            }
            if self
                .state
                .compare_exchange(SLOT_TAKING, SLOT_EMPTY, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return;
            }
        }
    }

    /// Retire whatever is outstanding (lease end, owner side) —
    /// without ever waiting: `FULL` is claimed-and-freed inline
    /// (bounded), a mid-write slot is marked `RETIRING` for the
    /// callback's publish to resolve (`RETIRING -> EMPTY`; its tag
    /// then bars delivery in any case), a `TAKING` slot is left to
    /// its claim's drop, and an already `RETIRING` slot is likewise
    /// left to resolve. If the publish wins the `WRITING` CAS race,
    /// the clear loops and retires the `FULL` it landed. A
    /// descheduled hook thread mid-deposit can therefore never
    /// stall lease end, arm, or peer-disconnect handling.
    pub fn clear(&self) {
        for _ in 0..SLOT_ATTEMPTS {
            match self.state.load(Ordering::Acquire) {
                SLOT_EMPTY => break,
                SLOT_FULL => {
                    if self
                        .state
                        .compare_exchange(
                            SLOT_FULL,
                            SLOT_TAKING,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        self.state.store(SLOT_EMPTY, Ordering::Release);
                        break;
                    }
                }
                SLOT_WRITING => {
                    if self
                        .state
                        .compare_exchange(
                            SLOT_WRITING,
                            SLOT_RETIRING,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .is_ok()
                    {
                        break;
                    }
                    // The publish won the race and landed `FULL`:
                    // loop and retire it rather than leaving a
                    // just-released key outstanding.
                }
                _ => break,
            }
        }
    }

    /// Whether a key is outstanding, mid-deposit, retiring, or
    /// claimed-but-unfinished. Owner-side peek for diagnostics and
    /// retirement checks; delivery itself goes through
    /// [`Self::claim`].
    #[must_use]
    pub fn is_occupied(&self) -> bool {
        self.state.load(Ordering::Acquire) != SLOT_EMPTY
    }
}

/// RAII delivery claim on the single outstanding slot, handed out by
/// [`CaptureLease::take_for_delivery`]. While a claim is alive the
/// slot stays occupied (`TAKING`): a second chord cannot pend
/// behind a blocked pipe write — it is refused at deposit and
/// falls back to manual entry. The owner translates off-hook,
/// revalidates with [`CaptureClaim::is_still_valid`] (again
/// immediately before the pipe send), sends, then calls
/// [`CaptureClaim::finish`] (or simply drops the claim) to free the
/// slot for the next chord; dropping without finishing discards
/// the key exactly the same way. Finishing is idempotent-safe: only
/// the claim's own tag releases the slot, never a successor's.
pub struct CaptureClaim<'a> {
    lease: &'a CaptureLease,
    key: RawRecordedKey,
    generation: u64,
    finished: AtomicBool,
}

impl<'a> CaptureClaim<'a> {
    /// The claimed raw key (full-width fields as captured).
    #[must_use]
    pub fn key(&self) -> &RawRecordedKey {
        &self.key
    }

    /// Lease generation the key was deposited under (its slot tag).
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether this key may still be sent to its lease peer at
    /// `now_ms`: its generation is still the armed one (no
    /// release/re-arm raced the claim) and that lease is still
    /// live. The owner checks after off-hook translation and again
    /// immediately before the pipe send.
    #[must_use]
    pub fn is_still_valid(&self, now_ms: u64) -> bool {
        self.lease.delivery_valid(self.generation, now_ms)
    }

    /// Retire the claim: free the slot for the next chord. Consumes
    /// the claim; dropping it unfinished has the identical effect.
    pub fn finish(self) {
        self.finish_inner();
    }

    fn finish_inner(&self) {
        if !self.finished.swap(true, Ordering::AcqRel) {
            self.lease.slot.release_claim(self.generation);
        }
    }
}

impl Drop for CaptureClaim<'_> {
    fn drop(&mut self) {
        self.finish_inner();
    }
}

/// The lease gate: versioned lease fields (owner-serialized writes,
/// lock-free callback reads) plus the generation-tagged single
/// slot. Owner mutations go through `&self` methods so the owner
/// can hold one `Arc<CaptureLease>` shared with the pipe server
/// threads; the writer lock linearizes every mutation, and the
/// generation counter + slot tags make callback deposits and
/// deliveries race-safe against concurrent owner changes.
pub struct CaptureLease {
    lease_id: AtomicU64,
    client_pid: AtomicU32,
    deadline_ms: AtomicU64,
    generation: AtomicU64,
    /// Seqlock version: even = stable, odd = a writer (holding
    /// `writer`) is mutating the fields above.
    version: AtomicU64,
    writer: Mutex<()>,
    slot: RecordSlot,
}

impl CaptureLease {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            lease_id: AtomicU64::new(0),
            client_pid: AtomicU32::new(0),
            deadline_ms: AtomicU64::new(0),
            generation: AtomicU64::new(0),
            version: AtomicU64::new(0),
            writer: Mutex::new(()),
            slot: RecordSlot::new(),
        }
    }

    fn lock_writer(&self) -> MutexGuard<'_, ()> {
        self.writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Field read for callers already holding the writer lock (the
    /// version is odd then, so [`Self::snapshot`] would refuse).
    fn current_unlocked(&self) -> CaptureLeaseSnapshot {
        CaptureLeaseSnapshot {
            lease_id: self.lease_id.load(Ordering::Relaxed),
            client_pid: self.client_pid.load(Ordering::Relaxed),
            deadline_ms: self.deadline_ms.load(Ordering::Relaxed),
            generation: self.generation.load(Ordering::Relaxed),
        }
    }

    /// Open a write section (writer lock held): readers that observe
    /// the odd version fail open instead of reading a torn tuple.
    fn begin_write(&self) {
        self.version.fetch_add(1, Ordering::AcqRel);
    }

    /// Close a write section: the fully published fields become
    /// readable as one coherent snapshot again.
    fn end_write(&self) {
        self.version.fetch_add(1, Ordering::Release);
    }

    /// The idle hook path needs only one load. A transition racing that
    /// probe may fail open; an armed result still requires full validation.
    #[cfg(windows)]
    pub(super) fn callback_snapshot(&self) -> CaptureLeaseSnapshot {
        if self.lease_id.load(Ordering::Relaxed) == 0 {
            CaptureLeaseSnapshot::UNARMED
        } else {
            self.snapshot()
        }
    }

    /// Callback-readable snapshot: a version-validated (seqlock)
    /// read of the four lease fields. Returns a coherent tuple, or
    /// the unarmed fail-open sentinel ([`CaptureLeaseSnapshot::UNARMED`])
    /// when a writer was mid-mutation or raced the read — never a
    /// torn `(id, pid, deadline, generation)` mix across a
    /// release/re-arm, and never a wait: one bounded pass, no lock,
    /// no allocation. An idle (released / never-armed) lease reads
    /// as unarmed with the current generation counter.
    #[must_use]
    pub fn snapshot(&self) -> CaptureLeaseSnapshot {
        let first = self.version.load(Ordering::Acquire);
        if !first.is_multiple_of(2) {
            return CaptureLeaseSnapshot::UNARMED;
        }
        let snap = self.current_unlocked();
        // Acquire fence before the version recheck: the relaxed
        // field loads above must complete before the final version
        // read, or on weakly ordered hardware a field load could
        // sink below the recheck and pair stale fields with a
        // fresh even version. (The first version load is Acquire,
        // which keeps the field loads from hoisting above it.)
        std::sync::atomic::fence(Ordering::Acquire);
        let second = self.version.load(Ordering::Relaxed);
        if second != first || !second.is_multiple_of(2) {
            return CaptureLeaseSnapshot::UNARMED;
        }
        if snap.lease_id == 0 {
            CaptureLeaseSnapshot {
                lease_id: 0,
                client_pid: 0,
                deadline_ms: 0,
                generation: snap.generation,
            }
        } else {
            snap
        }
    }

    /// Arm a new lease for a verified client pid. `now_ms` is the
    /// owner's monotonic clock read in the same domain the callback
    /// will use for liveness. Refuses `Busy` while another lease is
    /// live, `InvalidArgument` for a zero pid/id or out-of-range TTL.
    /// An expired-but-not-released lease never blocks a fresh arm
    /// (the TTL already failed it open; arming over it is the recovery).
    /// On success returns the new generation stamp for delivery
    /// validation. Arming over a live lease with the *same* id/pid is
    /// a renewal, not a re-arm (generation unchanged, outstanding
    /// slot key kept). Linearized under the writer lock; the slot
    /// retirement never waits on the hook.
    pub fn arm(
        &self,
        client_pid: u32,
        lease_id: NonZeroU64,
        ttl_ms: u32,
        now_ms: u64,
    ) -> Result<u64, CaptureLeaseError> {
        if client_pid == 0 || !(MIN_TTL_MS..=MAX_TTL_MS).contains(&ttl_ms) {
            return Err(CaptureLeaseError::InvalidArgument);
        }
        let _guard = self.lock_writer();
        let current = self.current_unlocked();
        if current.live_at(now_ms) {
            if current.lease_id == lease_id.get() && current.client_pid == client_pid {
                // Same lease re-armed (client retry): extend, keep the
                // generation so the outstanding key stays deliverable.
                let deadline = now_ms.saturating_add(u64::from(ttl_ms));
                self.begin_write();
                self.deadline_ms.store(deadline, Ordering::Relaxed);
                self.end_write();
                return Ok(current.generation);
            }
            return Err(CaptureLeaseError::Busy);
        }
        self.begin_write();
        self.slot.clear();
        self.client_pid.store(client_pid, Ordering::Relaxed);
        self.lease_id.store(lease_id.get(), Ordering::Relaxed);
        self.deadline_ms
            .store(now_ms.saturating_add(u64::from(ttl_ms)), Ordering::Relaxed);
        let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.end_write();
        Ok(generation)
    }

    /// Extend the live lease named `lease_id`. `StaleLease` when no
    /// lease is armed, the id differs, or the lease already expired at
    /// `now_ms` (renewal never resurrects an expired lease; the client
    /// must re-arm). Generation unchanged. Linearized under the
    /// writer lock.
    pub fn renew(
        &self,
        lease_id: NonZeroU64,
        ttl_ms: u32,
        now_ms: u64,
    ) -> Result<(), CaptureLeaseError> {
        if !(MIN_TTL_MS..=MAX_TTL_MS).contains(&ttl_ms) {
            return Err(CaptureLeaseError::InvalidArgument);
        }
        let _guard = self.lock_writer();
        let current = self.current_unlocked();
        if current.lease_id != lease_id.get() || !current.live_at(now_ms) {
            return Err(CaptureLeaseError::StaleLease);
        }
        self.begin_write();
        self.deadline_ms
            .store(now_ms.saturating_add(u64::from(ttl_ms)), Ordering::Relaxed);
        self.end_write();
        Ok(())
    }

    /// Release the lease named `lease_id` (explicit end, Escape,
    /// focus-loss end, record completion — the capture-pause end).
    /// Clears immediately: the fields drop under one version bracket
    /// (the callback fails open at once), the generation bumps, and
    /// the outstanding slot key is retired without waiting, so no
    /// stale key can be delivered after release. `StaleLease` when
    /// the named lease is not armed (already released or
    /// expired-and-replaced); releasing an expired-but-still-armed
    /// lease succeeds (it is still the current lease, just no longer
    /// live).
    pub fn release(&self, lease_id: NonZeroU64) -> Result<(), CaptureLeaseError> {
        let _guard = self.lock_writer();
        let current = self.current_unlocked();
        if current.lease_id == 0 || current.lease_id != lease_id.get() {
            return Err(CaptureLeaseError::StaleLease);
        }
        self.release_locked();
        Ok(())
    }

    /// Disconnect / teardown release: clear whatever lease is armed,
    /// regardless of id, retiring the outstanding slot key without
    /// waiting on the hook. Returns whether a lease was armed. Used
    /// by the pipe server on peer EOF (the connection-drop glue
    /// calls this) and by hook teardown.
    pub fn release_any(&self) -> bool {
        let _guard = self.lock_writer();
        if self.current_unlocked().lease_id == 0 {
            return false;
        }
        self.release_locked();
        true
    }

    /// Release only if the armed lease is still `lease_id` *and* the
    /// generation still equals `generation` (the stamp observed when
    /// the releaser started). The check and the clear happen under
    /// the one writer lock, so the decision is linearized: a release
    /// racing a re-arm can never clear the successor lease, and two
    /// concurrent exact releasers yield exactly one success. Returns
    /// whether it released.
    pub fn release_if_current(&self, lease_id: NonZeroU64, generation: u64) -> bool {
        let _guard = self.lock_writer();
        let current = self.current_unlocked();
        if current.lease_id != lease_id.get() || current.generation != generation {
            return false;
        }
        self.release_locked();
        true
    }

    /// Shared release body; caller holds the writer lock and has
    /// verified a lease is armed.
    fn release_locked(&self) {
        self.begin_write();
        self.slot.clear();
        self.lease_id.store(0, Ordering::Relaxed);
        self.client_pid.store(0, Ordering::Relaxed);
        self.deadline_ms.store(0, Ordering::Relaxed);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.end_write();
    }

    /// Current generation stamp (owner-side delivery validation).
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    /// Callback-side deposit of one relayed raw key, tagged with the
    /// lease generation captured at this hook event. Only the hook
    /// callback calls this, and only for a key its lane decision
    /// relayed. The deposit is refused (manual entry is the
    /// fallback) when the generation is `0`, when the single slot
    /// is already occupied, or when the generation recheck fails.
    /// The recheck runs only *after* the slot write is reserved
    /// (inside [`RecordSlot::push`]): an old callback that observed
    /// the previous generation before reserving therefore still
    /// sees the re-arm and aborts to `EMPTY`, and a lease ending
    /// concurrently marks the reservation `RETIRING` for the
    /// publish step to resolve — no path deposits into a
    /// successor's slot. A torn snapshot fails the recheck (the
    /// unarmed sentinel never matches). Lock-free, allocation-free,
    /// never waits.
    pub fn push_from_callback(&self, key: RawRecordedKey, event_generation: u64) -> bool {
        if event_generation == 0 {
            return false;
        }
        self.slot.push(key, event_generation, || {
            let snap = self.snapshot();
            snap.lease_id != 0 && snap.generation == event_generation
        })
    }

    /// Whether a raw key is outstanding, mid-deposit, retiring, or
    /// claimed-but-unfinished (owner peek).
    #[must_use]
    pub fn has_outstanding(&self) -> bool {
        self.slot.is_occupied()
    }

    /// Owner-side delivery claim: takes the outstanding key under
    /// the coherent current generation into an RAII
    /// [`CaptureClaim`]. The slot stays occupied until the claim is
    /// finished or dropped, so no second chord can pend behind a
    /// blocked write. `None` when the slot is empty, mid-write,
    /// already claimed, retiring, or the lease snapshot is
    /// torn/idle. The claim's generation is the deposit tag itself —
    /// never re-stamped at take time.
    pub fn take_for_delivery(&self) -> Option<CaptureClaim<'_>> {
        let snap = self.snapshot();
        if snap.lease_id == 0 {
            return None;
        }
        self.slot
            .claim(snap.generation)
            .map(|(tag, key)| CaptureClaim {
                lease: self,
                key,
                generation: tag,
                finished: AtomicBool::new(false),
            })
    }

    /// Whether a key taken under `generation` may still be delivered
    /// to the lease peer: a coherent snapshot shows that exact
    /// generation still armed and live at `now_ms`. Call after
    /// off-hook translation and again immediately before sending.
    #[must_use]
    pub fn delivery_valid(&self, generation: u64, now_ms: u64) -> bool {
        if generation == 0 {
            return false;
        }
        let snap = self.snapshot();
        snap.generation == generation && snap.live_at(now_ms)
    }

    /// TTL as a `Duration` for the arm/renew call sites that think in
    /// durations; the wire carries milliseconds and the lease core
    /// only ever compares against its `now_ms` domain.
    #[must_use]
    pub fn ttl_duration(ttl_ms: u32) -> Duration {
        Duration::from_millis(u64::from(ttl_ms))
    }
}

impl Default for CaptureLease {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn lease(id: u64) -> NonZeroU64 {
        NonZeroU64::new(id).expect("nonzero")
    }

    fn raw_key(vk: u32) -> RawRecordedKey {
        RawRecordedKey {
            scan_code: vk,
            vk_code: vk,
            extended: false,
            modifiers_super: true,
            modifiers_ctrl: false,
            modifiers_alt: false,
            modifiers_shift: false,
            layout: 0x0409,
        }
    }

    /// Deposit helper: the event generation is the coherent snapshot
    /// generation at deposit time, exactly as the callback stamps it.
    fn deposit(gate: &CaptureLease, key: RawRecordedKey) -> bool {
        let tgen = gate.snapshot().generation;
        gate.push_from_callback(key, tgen)
    }

    #[test]
    fn arm_binds_pid_id_and_deadline_and_snapshots() {
        let gate = CaptureLease::new();
        let snap = gate.snapshot();
        assert_eq!(snap.lease_id(), None);
        assert!(!snap.live_at(0));
        let stamp = gate.arm(4242, lease(7), 10_000, 1000).expect("arm");
        let snap = gate.snapshot();
        assert_eq!(snap.lease_id(), Some(lease(7)));
        assert_eq!(snap.client_pid, 4242);
        assert_eq!(snap.deadline_ms, 11_000);
        assert_eq!(snap.generation, stamp);
        assert!(snap.live_at(10_999));
        // Deadline is exclusive: fail-open at the deadline itself.
        assert!(!snap.live_at(11_000));
    }

    #[test]
    fn arm_refuses_busy_and_invalid_arguments() {
        let gate = CaptureLease::new();
        gate.arm(1, lease(7), 1000, 0).expect("arm");
        assert_eq!(
            gate.arm(2, lease(8), 1000, 10),
            Err(CaptureLeaseError::Busy)
        );
        assert_eq!(
            gate.arm(1, lease(8), 1000, 10),
            Err(CaptureLeaseError::Busy),
            "same pid, different lease id is still busy"
        );
        assert_eq!(
            gate.arm(0, lease(9), 1000, 10),
            Err(CaptureLeaseError::InvalidArgument)
        );
        assert_eq!(
            gate.arm(3, lease(9), 0, 10),
            Err(CaptureLeaseError::InvalidArgument)
        );
        assert_eq!(
            gate.arm(3, lease(9), 10_001, 10),
            Err(CaptureLeaseError::InvalidArgument)
        );
    }

    #[test]
    fn same_lease_rearm_extends_without_generation_bump() {
        let gate = CaptureLease::new();
        let stamp = gate.arm(1, lease(7), 1000, 0).expect("arm");
        assert!(deposit(&gate, raw_key(0x48)));
        let gen2 = gate.arm(1, lease(7), 2000, 500).expect("re-arm");
        assert_eq!(stamp, gen2);
        assert_eq!(gate.snapshot().deadline_ms, 2500);
        // The outstanding key survives the same-lease re-arm.
        let claim = gate.take_for_delivery().expect("key survives");
        assert_eq!(claim.generation(), stamp);
        assert_eq!(claim.key().vk_code, 0x48);
        assert!(gate.delivery_valid(claim.generation(), 600));
        claim.finish();
    }

    #[test]
    fn expired_lease_never_blocks_a_fresh_arm_and_retires_stale_key() {
        let gate = CaptureLease::new();
        gate.arm(1, lease(7), 100, 0).expect("arm");
        assert!(deposit(&gate, raw_key(0x48)));
        // At the deadline the old lease is dead; a new arm succeeds and
        // bumps the generation, invalidating the old stamp, and the
        // stale outstanding key is retired by the arm's slot clear.
        let stamp = gate.arm(2, lease(8), 1000, 100).expect("arm over expired");
        assert_eq!(gate.snapshot().lease_id(), Some(lease(8)));
        assert_eq!(gate.snapshot().generation, stamp);
        assert!(!gate.has_outstanding());
        assert!(gate.take_for_delivery().is_none());
    }

    #[test]
    fn renew_only_extends_the_live_named_lease() {
        let gate = CaptureLease::new();
        gate.arm(1, lease(7), 1000, 0).expect("arm");
        assert_eq!(
            gate.renew(lease(8), 1000, 10),
            Err(CaptureLeaseError::StaleLease)
        );
        gate.renew(lease(7), 5000, 900).expect("renew");
        assert_eq!(gate.snapshot().deadline_ms, 5900);
        // After expiry a renewal is stale, never a resurrection.
        assert_eq!(
            gate.renew(lease(7), 1000, 5900),
            Err(CaptureLeaseError::StaleLease)
        );
        assert_eq!(
            gate.renew(lease(7), 0, 10),
            Err(CaptureLeaseError::InvalidArgument)
        );
    }

    #[test]
    fn release_clears_immediately_and_invalidates_delivery() {
        let gate = CaptureLease::new();
        let stamp = gate.arm(1, lease(7), 10_000, 0).expect("arm");
        assert!(deposit(&gate, raw_key(0x48)));
        let claim = gate.take_for_delivery().expect("key");
        assert_eq!(claim.key().vk_code, 0x48);
        assert!(gate.delivery_valid(claim.generation(), 100));
        claim.finish();
        // Capture-pause end retires any outstanding key: deposit a
        // second one, then release and prove it is gone.
        assert!(deposit(&gate, raw_key(0x4A)));
        gate.release(lease(7)).expect("release");
        assert_eq!(gate.snapshot().lease_id(), None);
        assert!(
            !gate.delivery_valid(stamp, 100),
            "released batch never delivers"
        );
        // A second release of the same id is stale.
        assert_eq!(gate.release(lease(7)), Err(CaptureLeaseError::StaleLease));
        // The outstanding key did not survive release.
        assert!(!gate.has_outstanding());
        assert!(gate.take_for_delivery().is_none());
    }

    #[test]
    fn release_racing_rearm_never_clears_the_successor() {
        let gate = CaptureLease::new();
        let stamp7 = gate.arm(1, lease(7), 10_000, 0).expect("arm 7");
        gate.release(lease(7)).expect("release 7");
        let stamp8 = gate.arm(2, lease(8), 10_000, 10).expect("arm 8");
        assert_ne!(stamp7, stamp8);
        // The 7-era releaser arrives late with its old generation.
        assert!(!gate.release_if_current(lease(7), stamp7));
        assert_eq!(gate.snapshot().lease_id(), Some(lease(8)));
        assert!(gate.snapshot().live_at(20));
        // The current releaser with the right stamp still works.
        assert!(gate.release_if_current(lease(8), stamp8));
        assert_eq!(gate.snapshot().lease_id(), None);
    }

    #[test]
    fn exact_release_is_linearized_under_concurrency() {
        // Two concurrent exact releasers for the same (id, generation)
        // yield exactly one success, and a stale releaser hammering
        // afterwards can never clear the successor lease.
        let gate = Arc::new(CaptureLease::new());
        let stamp7 = gate.arm(1, lease(7), 10_000, 0).expect("arm 7");
        let mut handles = Vec::new();
        for _ in 0..2 {
            let shared = Arc::clone(&gate);
            handles.push(std::thread::spawn(move || {
                shared.release_if_current(lease(7), stamp7)
            }));
        }
        let wins: usize = handles
            .into_iter()
            .map(|h| usize::from(h.join().expect("join")))
            .sum();
        assert_eq!(wins, 1, "exactly one linearized exact release");
        let stamp8 = gate.arm(2, lease(8), 10_000, 10).expect("arm 8");
        let shared = Arc::clone(&gate);
        let stale = std::thread::spawn(move || {
            (0..200).all(|_| !shared.release_if_current(lease(7), stamp7))
        });
        assert!(stale.join().expect("join"), "stale releaser never wins");
        let snap = gate.snapshot();
        assert_eq!(snap.lease_id(), Some(lease(8)));
        assert_eq!(snap.generation, stamp8);
        assert!(snap.live_at(20));
    }

    #[test]
    fn snapshot_is_never_torn_across_concurrent_rearm() {
        // A writer cycles A(id7/pid1/deadline1000) <-> B(id8/pid2/
        // deadline2000) as fast as it can; every snapshot must be
        // either unarmed or exactly one lease's coherent tuple —
        // never a mix (e.g. pid1 with deadline2000).
        let gate = Arc::new(CaptureLease::new());
        let writer = {
            let shared = Arc::clone(&gate);
            std::thread::spawn(move || {
                for _ in 0..2_000 {
                    let _ = shared.arm(1, lease(7), 1000, 0);
                    let _ = shared.release(lease(7));
                    let _ = shared.arm(2, lease(8), 2000, 0);
                    let _ = shared.release(lease(8));
                }
            })
        };
        for _ in 0..2_000 {
            let snap = gate.snapshot();
            if snap.lease_id == 0 {
                continue;
            }
            let coherent_a = snap.lease_id == 7 && snap.client_pid == 1 && snap.deadline_ms == 1000;
            let coherent_b = snap.lease_id == 8 && snap.client_pid == 2 && snap.deadline_ms == 2000;
            assert!(
                coherent_a || coherent_b,
                "torn snapshot: id={} pid={} deadline={} gen={}",
                snap.lease_id,
                snap.client_pid,
                snap.deadline_ms,
                snap.generation
            );
            assert!(snap.generation != 0, "armed snapshot carries a generation");
        }
        writer.join().expect("writer join");
    }

    #[test]
    fn release_any_clears_whatever_is_armed_and_retires_the_key() {
        // The connection-drop glue calls `release_any` on peer EOF:
        // the outstanding key must not survive it.
        let gate = CaptureLease::new();
        assert!(!gate.release_any());
        gate.arm(1, lease(7), 10_000, 0).expect("arm");
        assert!(deposit(&gate, raw_key(0x48)));
        assert!(gate.release_any());
        assert_eq!(gate.snapshot().lease_id(), None);
        assert!(!gate.has_outstanding());
        assert!(gate.take_for_delivery().is_none());
        assert!(!gate.release_any());
    }

    #[test]
    fn old_lease_callback_deposit_after_rearm_is_refused() {
        // Deterministic cross-peer regression: the callback snapshots
        // lease A, A ends while the slot is EMPTY, B arms, and only
        // then does the old callback deposit — tagged with A's
        // generation. The deposit must be refused before it touches
        // the slot, so no A-key can ever be taken stamped with B's
        // generation (the previous untagged take stamped whatever
        // generation was current at take time).
        let gate = CaptureLease::new();
        let stamp_a = gate.arm(1, lease(7), 10_000, 0).expect("arm A");
        let snap_a = gate.snapshot();
        assert_eq!(snap_a.generation, stamp_a);
        assert!(!gate.has_outstanding(), "slot empty when A ends");
        gate.release(lease(7)).expect("release A");
        let stamp_b = gate.arm(2, lease(8), 10_000, 10).expect("arm B");
        assert!(stamp_b > stamp_a);
        // The stale callback finally runs its deposit.
        assert!(!gate.push_from_callback(raw_key(0x48), snap_a.generation));
        assert!(
            !gate.has_outstanding(),
            "stale deposit never entered the slot"
        );
        assert!(gate.take_for_delivery().is_none(), "nothing to leak to B");
        // Untagged (generation 0) deposits are refused the same way.
        assert!(!gate.push_from_callback(raw_key(0x48), 0));
        // B's own callback deposits and claims under B's tag only.
        assert!(gate.push_from_callback(raw_key(0x4A), stamp_b));
        let claim = gate.take_for_delivery().expect("B key");
        assert_eq!(claim.generation(), stamp_b);
        assert_eq!(claim.key().vk_code, 0x4A);
        claim.finish();
    }

    #[test]
    fn stale_tagged_full_key_is_retired_unclaimed_at_take() {
        // Slot-level backstop: even if a stale-tagged key somehow
        // reached FULL (publish racing retirement), the take for the
        // current generation retires it unclaimed instead of handing
        // it out, and the slot is free for the current key after.
        let slot = RecordSlot::new();
        assert!(slot.push(raw_key(0x48), 7, || true));
        assert!(
            slot.claim(9).is_none(),
            "tag 7 never delivers to generation 9"
        );
        assert!(!slot.is_occupied(), "stale key retired by the refused take");
        assert!(slot.push(raw_key(0x4A), 9, || true));
        let (tag, key) = slot.claim(9).expect("current key");
        assert_eq!(tag, 9);
        assert_eq!(key.vk_code, 0x4A);
        slot.release_claim(tag);
        assert!(!slot.is_occupied());
    }

    #[test]
    fn claim_retention_blocks_a_second_pending_chord() {
        // RAII bound: while a delivery claim is alive (blocked pipe
        // write), the slot stays occupied — a second chord is
        // refused, never accumulated behind the first. Finishing
        // the claim frees the slot for exactly the next chord.
        let gate = CaptureLease::new();
        let stamp = gate.arm(1, lease(7), 10_000, 0).expect("arm");
        assert!(deposit(&gate, raw_key(0x48)));
        let claim = gate.take_for_delivery().expect("delivery claim");
        assert_eq!(claim.key().vk_code, 0x48);
        assert!(gate.has_outstanding(), "claimed slot stays outstanding");
        assert!(gate.take_for_delivery().is_none(), "no second claim");
        assert!(
            !gate.push_from_callback(raw_key(0x4A), stamp),
            "second chord refused"
        );
        claim.finish();
        assert!(!gate.has_outstanding(), "finish retires the claim");
        assert!(gate.push_from_callback(raw_key(0x4A), stamp));
        let next = gate.take_for_delivery().expect("next chord");
        assert_eq!(next.key().vk_code, 0x4A);
        next.finish();
    }

    #[test]
    fn claim_drop_without_finish_also_retires_and_is_tag_scoped() {
        let gate = CaptureLease::new();
        gate.arm(1, lease(7), 10_000, 0).expect("arm");
        assert!(deposit(&gate, raw_key(0x48)));
        let claim = gate.take_for_delivery().expect("claim");
        let tgen = claim.generation();
        drop(claim);
        assert!(!gate.has_outstanding(), "drop retires like finish");
        // A stale claim finish can never free a successor deposit:
        // releasing an old tag against a slot holding a new key is a
        // no-op (tag-scoped release).
        assert!(deposit(&gate, raw_key(0x4A)));
        gate.slot.release_claim(tgen.wrapping_add(99));
        assert!(
            gate.has_outstanding(),
            "successor key untouched by stale release"
        );
        let claim2 = gate.take_for_delivery().expect("successor key");
        assert_eq!(claim2.key().vk_code, 0x4A);
        claim2.finish();
    }

    #[test]
    fn clear_never_waits_on_a_mid_write_callback() {
        // Slot-level: a callback descheduled between its CAS and
        // publish must not stall retirement. `clear` marks RETIRING
        // and returns; the callback's later production publish then
        // resolves RETIRING -> EMPTY instead of landing FULL — a
        // retired deposit never becomes deliverable, with or
        // without an active reader.
        let slot = RecordSlot::new();
        assert!(slot.push(raw_key(0x48), 7, || true));
        // Rewind to the mid-write shape a descheduled callback shows:
        // state WRITING with its payload already stored.
        slot.state.store(SLOT_WRITING, Ordering::Relaxed);
        slot.clear();
        assert_eq!(slot.state.load(Ordering::Relaxed), SLOT_RETIRING);
        assert!(slot.is_occupied(), "retiring is occupied until resolved");
        // The callback resumes and runs the production publish step.
        assert!(!slot.publish(), "retired write must not land FULL");
        assert_eq!(slot.state.load(Ordering::Relaxed), SLOT_EMPTY);
        assert!(!slot.is_occupied(), "publish resolved the retirement");
        // And the slot is immediately reusable by the successor.
        assert!(slot.push(raw_key(0x4A), 9, || true));
        let (tag, key) = slot.claim(9).expect("successor key");
        assert_eq!(tag, 9);
        assert_eq!(key.vk_code, 0x4A);
        slot.release_claim(tag);
    }

    #[test]
    fn failed_recheck_after_reserve_aborts_to_empty() {
        // Ordering guard: the generation recheck runs after the
        // WRITING reservation. A failing recheck (the depositing
        // lease ended / was superseded meanwhile) abandons the
        // reservation back to EMPTY — never stuck mid-write, never
        // consultable as a key — and the slot is instantly reusable.
        let slot = RecordSlot::new();
        assert!(!slot.push(raw_key(0x48), 7, || false));
        assert_eq!(slot.state.load(Ordering::Relaxed), SLOT_EMPTY);
        assert!(!slot.is_occupied());
        assert!(slot.push(raw_key(0x4A), 7, || true));
        let (tag, key) = slot.claim(7).expect("key after abort");
        assert_eq!(tag, 7);
        assert_eq!(key.vk_code, 0x4A);
        slot.release_claim(tag);
        assert!(!slot.is_occupied());
    }

    #[test]
    fn single_slot_refuses_the_newer_chord() {
        let gate = CaptureLease::new();
        gate.arm(1, lease(7), 10_000, 0).expect("arm");
        assert!(deposit(&gate, raw_key(0x48)));
        // Occupied: the newer chord is not relayed and never queued
        // behind the first; the first chord keeps the slot.
        assert!(!deposit(&gate, raw_key(0x4A)));
        let claim = gate.take_for_delivery().expect("first key");
        assert_eq!(claim.key().vk_code, 0x48, "the first chord keeps the slot");
        claim.finish();
    }

    #[test]
    fn slot_preserves_full_width_scan_vk_layout_and_flags() {
        // Every field above byte/word width: no packing, no
        // truncation, no saturation anywhere in the slot.
        let gate = CaptureLease::new();
        gate.arm(1, lease(7), 10_000, 0).expect("arm");
        let wide = RawRecordedKey {
            scan_code: 0xDEAD_BEEF,
            vk_code: 0x1234_5678,
            extended: true,
            modifiers_super: true,
            modifiers_ctrl: true,
            modifiers_alt: false,
            modifiers_shift: true,
            layout: 0xFEDC_BA98_7654_3210,
        };
        assert!(deposit(&gate, wide));
        let claim = gate.take_for_delivery().expect("wide key");
        assert_eq!(*claim.key(), wide);
        claim.finish();
        // The all-zero key is a legitimate deposit too (no packed
        // empty-marker collision): it round-trips exactly.
        let zero = RawRecordedKey {
            scan_code: 0,
            vk_code: 0,
            extended: false,
            modifiers_super: false,
            modifiers_ctrl: false,
            modifiers_alt: false,
            modifiers_shift: false,
            layout: 0,
        };
        assert!(deposit(&gate, zero));
        let claim = gate.take_for_delivery().expect("zero key");
        assert_eq!(*claim.key(), zero);
        claim.finish();
    }

    #[test]
    fn renewal_keeps_generation_so_inflight_key_stays_valid() {
        let gate = CaptureLease::new();
        gate.arm(1, lease(7), 10_000, 0).expect("arm");
        assert!(deposit(&gate, raw_key(0x48)));
        let claim = gate.take_for_delivery().expect("key");
        gate.renew(lease(7), 10_000, 5000).expect("renew");
        assert!(claim.is_still_valid(6000));
        // ...but not past the renewed deadline.
        assert!(!claim.is_still_valid(15_000));
        claim.finish();
    }

    #[test]
    fn ttl_duration_matches_the_wire_milliseconds() {
        assert_eq!(CaptureLease::ttl_duration(250), Duration::from_millis(250));
    }
}
