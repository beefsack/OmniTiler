//! GNOME capture-pause lease for chord recording (settings architecture
//! sections 3.1-3.3, decision `S4`).
//!
//! [`CapturePauseLease`] is split like the parent reducer: its methods
//! (`start`, `cancel`, `apply`) are pure state transitions returning at
//! most one [`Effect`], and [`CapturePauseLease::effect_task`] is the
//! only impure seam, turning an effect into an iced task. The single
//! `State` enum is the whole machine: at most one transport operation
//! (Begin/Renew/End) is ever in flight, replies and renewal-timer ticks
//! are accepted only when their sequence and lease id match the state
//! carrying them, and a cancel requested while a Begin/Renew is in
//! flight moves to the matching Ending state - the `End` effect is
//! issued only after that reply arrives, never overtaking it.
//!
//! The renewal-timer task is abortable: launching an `End` effect (or
//! replacing the timer) aborts its handle first, and the machine also
//! rejects the now-stale tick. Transport tasks are never aborted - a
//! blocking call drains to its reply and the machine acts on it.
//!
//! Each attempt gets a dedicated `DBusDaemonControlClient`, created by
//! `effect_task(Begin)` and reused for Renew/End. `apply` drops it on
//! every terminal transition (End completion or any failure), closing
//! that D-Bus peer connection so the broker releases the lease on
//! disconnect as a backstop. No call is retried: a failure settles the
//! lease as `Status::Failed`, which the parent renders as its
//! unavailable/manual-entry view.
//!
//! Focus and capture intent are owned entirely by the parent: it
//! refuses unfocused starts, calls [`CapturePauseLease::start`] only
//! while focused (the lease likewise refuses `focused == false`, with
//! no deferred state), and calls [`CapturePauseLease::cancel`] on
//! focus loss. While recording is ACKed, a renewal timer fires every
//! 4 s against a 10 s broker TTL.
//!
//! A `Relayed` Begin ACK is a protocol mismatch on this GNOME-only
//! slice (local recording reads iced key events directly, never a
//! relayed stream): the lease issues a clean `End`, never records,
//! and settles as `Failed(ProtocolMismatch)` for manual entry.
//!
//! Close gating: the parent defers `window::close` while
//! `!lease.settled()`. Settling waits for the in-flight reply and then
//! for `End`. Once the connection exists each D-Bus method call is
//! bounded by the client's 2 s method timeout; the initial lazy bus
//! handshake rides the first Begin call and sits outside that timeout,
//! so a close racing the first Begin waits for the handshake plus at
//! most one bounded End call.
//!
//! Conservative TTL gating: the runner stamps `started_at` immediately
//! before each Begin/Renew client call and carries it in the reply
//! message, so `started_at + 10s` is a lower bound on the broker
//! deadline regardless of handshake or reply delay. The parent gates
//! keyboard input on [`CapturePauseLease::is_recording_at`] with the
//! event instant, and a renewal tick stamped at or past that bound is
//! refused locally with an explicit `End` (settling as
//! `Failed(StaleLease)`) instead of a doomed Renew. A Begin/Renew ACK
//! processed at or past its own bound likewise Ends as `StaleLease`
//! without entering Recording or arming renewal.

use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tiler_settings::daemon_control::{CapturePauseMode, DaemonControlClient, DaemonControlError};

#[cfg(target_os = "linux")]
use tiler_settings::daemon_control::DBusDaemonControlClient;

/// Broker-side lease TTL for every Begin/Renew (the wire maximum).
pub(crate) const LEASE_TTL_MS: u32 = 10_000;

/// [`LEASE_TTL_MS`] as a duration, for deadline arithmetic.
const LEASE_TTL: Duration = Duration::from_millis(LEASE_TTL_MS as u64);

/// Renewal cadence while recording is active.
pub(crate) const RENEW_INTERVAL: Duration = Duration::from_secs(4);

/// Outcome messages from the task runner back into the lease.
#[derive(Debug, Clone)]
pub(crate) enum Message {
    BeginFinished {
        seq: u64,
        lease_id: NonZeroU64,
        /// Stamped immediately before the Begin call in the runner.
        started_at: Instant,
        outcome: Result<CapturePauseMode, DaemonControlError>,
    },
    RenewFinished {
        seq: u64,
        lease_id: NonZeroU64,
        /// Stamped immediately before the Renew call in the runner.
        started_at: Instant,
        outcome: Result<(), DaemonControlError>,
    },
    EndFinished {
        seq: u64,
        lease_id: NonZeroU64,
        outcome: Result<(), DaemonControlError>,
    },
    RenewTimerElapsed {
        seq: u64,
        lease_id: NonZeroU64,
        /// Stamped by the timer future when it fires.
        now: Instant,
    },
}

/// Caller-visible lease status. `Failed` carries the error that
/// settled the lease; show manual entry in that state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Idle,
    Starting,
    Recording(CapturePauseMode),
    Ending,
    Failed(DaemonControlError),
}

/// One effect the pure machine asks the runner to perform. Every
/// transition produces at most one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Effect {
    Begin { seq: u64, lease_id: NonZeroU64 },
    Renew { seq: u64, lease_id: NonZeroU64 },
    End { seq: u64, lease_id: NonZeroU64 },
    RenewTimer { seq: u64, lease_id: NonZeroU64 },
}

/// The whole serialized machine in one enum: each non-idle variant
/// carries the sequence of the one operation it is waiting on, so a
/// reply or tick either matches its state exactly or is stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Beginning {
        seq: u64,
        lease_id: NonZeroU64,
    },
    ActiveTimer {
        seq: u64,
        lease_id: NonZeroU64,
        mode: CapturePauseMode,
        /// Start of the ACKed call that armed the current deadline
        /// lower bound (`started_at + LEASE_TTL`).
        started_at: Instant,
    },
    ActiveRenew {
        seq: u64,
        lease_id: NonZeroU64,
        mode: CapturePauseMode,
        /// Deadline base of the last ACKed call; the in-flight Renew
        /// re-bases it only when its reply lands.
        started_at: Instant,
    },
    EndingAwaitBegin {
        seq: u64,
        lease_id: NonZeroU64,
    },
    EndingAwaitRenew {
        seq: u64,
        lease_id: NonZeroU64,
    },
    EndingAwaitEnd {
        seq: u64,
        lease_id: NonZeroU64,
    },
}

/// Pure serialized lease state. No I/O, no client: transitions return
/// [`Effect`] data for the runner.
#[derive(Debug, Clone)]
struct LeaseMachine {
    state: State,
    next_lease_id: u64,
    next_seq: u64,
    /// Error that settled the lease, meaningful only in `State::Idle`.
    /// A recorded protocol mismatch survives a later End failure.
    error: Option<DaemonControlError>,
}

impl LeaseMachine {
    fn new() -> Self {
        Self {
            state: State::Idle,
            next_lease_id: 1,
            next_seq: 1,
            error: None,
        }
    }

    fn is_recording(&self) -> bool {
        matches!(
            self.state,
            State::ActiveTimer { .. } | State::ActiveRenew { .. }
        )
    }

    fn is_recording_at(&self, now: Instant) -> bool {
        match self.state {
            State::ActiveTimer { started_at, .. } | State::ActiveRenew { started_at, .. } => {
                now < started_at + LEASE_TTL
            }
            _ => false,
        }
    }

    fn settled(&self) -> bool {
        self.state == State::Idle
    }

    fn status(&self) -> Status {
        match self.state {
            State::Idle => match self.error {
                Some(error) => Status::Failed(error),
                None => Status::Idle,
            },
            State::Beginning { .. } => Status::Starting,
            State::ActiveTimer { mode, .. } | State::ActiveRenew { mode, .. } => {
                Status::Recording(mode)
            }
            State::EndingAwaitBegin { .. }
            | State::EndingAwaitRenew { .. }
            | State::EndingAwaitEnd { .. } => Status::Ending,
        }
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.checked_add(1).unwrap_or(1);
        seq
    }

    fn alloc_lease_id(&mut self) -> NonZeroU64 {
        let lease_id = self.next_lease_id;
        self.next_lease_id = self.next_lease_id.checked_add(1).unwrap_or(1);
        NonZeroU64::new(lease_id).expect("lease ids start at 1 and wrap to 1, never 0")
    }

    fn begin_attempt(&mut self) -> Effect {
        let lease_id = self.alloc_lease_id();
        let seq = self.alloc_seq();
        self.error = None;
        self.state = State::Beginning { seq, lease_id };
        Effect::Begin { seq, lease_id }
    }

    fn schedule_renewal(
        &mut self,
        lease_id: NonZeroU64,
        mode: CapturePauseMode,
        started_at: Instant,
    ) -> Effect {
        let seq = self.alloc_seq();
        self.state = State::ActiveTimer {
            seq,
            lease_id,
            mode,
            started_at,
        };
        Effect::RenewTimer { seq, lease_id }
    }

    fn issue_renewal(
        &mut self,
        lease_id: NonZeroU64,
        mode: CapturePauseMode,
        started_at: Instant,
    ) -> Effect {
        let seq = self.alloc_seq();
        self.state = State::ActiveRenew {
            seq,
            lease_id,
            mode,
            started_at,
        };
        Effect::Renew { seq, lease_id }
    }

    fn issue_end(&mut self, lease_id: NonZeroU64) -> Effect {
        let seq = self.alloc_seq();
        self.state = State::EndingAwaitEnd { seq, lease_id };
        Effect::End { seq, lease_id }
    }

    fn finish_to_idle(&mut self, error: Option<DaemonControlError>) {
        self.state = State::Idle;
        if self.error.is_none() {
            self.error = error;
        }
    }

    fn start(&mut self, focused: bool) -> Option<Effect> {
        if !focused || self.state != State::Idle {
            return None;
        }
        Some(self.begin_attempt())
    }

    fn cancel(&mut self) -> Option<Effect> {
        match self.state {
            State::Idle
            | State::EndingAwaitBegin { .. }
            | State::EndingAwaitRenew { .. }
            | State::EndingAwaitEnd { .. } => None,
            State::Beginning { seq, lease_id } => {
                self.state = State::EndingAwaitBegin { seq, lease_id };
                None
            }
            State::ActiveTimer { lease_id, .. } => Some(self.issue_end(lease_id)),
            State::ActiveRenew { seq, lease_id, .. } => {
                self.state = State::EndingAwaitRenew { seq, lease_id };
                None
            }
        }
    }

    fn handle(&mut self, message: Message, now: Instant) -> Option<Effect> {
        match message {
            Message::BeginFinished {
                seq,
                lease_id,
                started_at,
                outcome,
            } => self.on_begin_finished(seq, lease_id, started_at, outcome, now),
            Message::RenewFinished {
                seq,
                lease_id,
                started_at,
                outcome,
            } => self.on_renew_finished(seq, lease_id, started_at, outcome, now),
            Message::EndFinished {
                seq,
                lease_id,
                outcome,
            } => self.on_end_finished(seq, lease_id, outcome),
            Message::RenewTimerElapsed {
                seq,
                lease_id,
                now: elapsed_at,
            } => self.on_timer_elapsed(seq, lease_id, elapsed_at),
        }
    }

    fn on_begin_finished(
        &mut self,
        seq: u64,
        lease_id: NonZeroU64,
        started_at: Instant,
        outcome: Result<CapturePauseMode, DaemonControlError>,
        now: Instant,
    ) -> Option<Effect> {
        match self.state {
            State::Beginning {
                seq: expected_seq,
                lease_id: expected_lease,
            } if expected_seq == seq && expected_lease == lease_id => match outcome {
                Ok(CapturePauseMode::Direct) => {
                    if now >= started_at + LEASE_TTL {
                        // ACK processed at or past the conservative
                        // deadline lower bound (handshake or UI stall):
                        // the pause may already be expired broker-side,
                        // so End as stale without showing Recording.
                        self.error = Some(DaemonControlError::StaleLease);
                        Some(self.issue_end(lease_id))
                    } else {
                        Some(self.schedule_renewal(lease_id, CapturePauseMode::Direct, started_at))
                    }
                }
                Ok(CapturePauseMode::Relayed) => {
                    self.error = Some(DaemonControlError::ProtocolMismatch);
                    Some(self.issue_end(lease_id))
                }
                Err(error) => {
                    self.finish_to_idle(Some(error));
                    None
                }
            },
            State::EndingAwaitBegin {
                seq: expected_seq,
                lease_id: expected_lease,
            } if expected_seq == seq && expected_lease == lease_id => {
                match outcome {
                    Ok(CapturePauseMode::Relayed) => {
                        self.error = Some(DaemonControlError::ProtocolMismatch);
                    }
                    Ok(CapturePauseMode::Direct) | Err(_) => {}
                }
                match outcome {
                    Ok(_) => Some(self.issue_end(lease_id)),
                    Err(error) => {
                        self.finish_to_idle(Some(error));
                        None
                    }
                }
            }
            _ => None,
        }
    }

    fn on_renew_finished(
        &mut self,
        seq: u64,
        lease_id: NonZeroU64,
        started_at: Instant,
        outcome: Result<(), DaemonControlError>,
        now: Instant,
    ) -> Option<Effect> {
        match self.state {
            State::ActiveRenew {
                seq: expected_seq,
                lease_id: expected_lease,
                mode,
                ..
            } if expected_seq == seq && expected_lease == lease_id => match outcome {
                Ok(()) => {
                    if now >= started_at + LEASE_TTL {
                        // Same stale-ACK guard as Begin: End as stale
                        // without re-arming renewal or staying Recording.
                        self.error = Some(DaemonControlError::StaleLease);
                        Some(self.issue_end(lease_id))
                    } else {
                        Some(self.schedule_renewal(lease_id, mode, started_at))
                    }
                }
                Err(error) => {
                    self.finish_to_idle(Some(error));
                    None
                }
            },
            State::EndingAwaitRenew {
                seq: expected_seq,
                lease_id: expected_lease,
            } if expected_seq == seq && expected_lease == lease_id => match outcome {
                Ok(()) => Some(self.issue_end(lease_id)),
                Err(error) => {
                    self.finish_to_idle(Some(error));
                    None
                }
            },
            _ => None,
        }
    }

    fn on_end_finished(
        &mut self,
        seq: u64,
        lease_id: NonZeroU64,
        outcome: Result<(), DaemonControlError>,
    ) -> Option<Effect> {
        match self.state {
            State::EndingAwaitEnd {
                seq: expected_seq,
                lease_id: expected_lease,
            } if expected_seq == seq && expected_lease == lease_id => {
                self.finish_to_idle(outcome.err());
                None
            }
            _ => None,
        }
    }

    fn on_timer_elapsed(&mut self, seq: u64, lease_id: NonZeroU64, now: Instant) -> Option<Effect> {
        match self.state {
            State::ActiveTimer {
                seq: expected_seq,
                lease_id: expected_lease,
                mode,
                started_at,
            } if expected_seq == seq && expected_lease == lease_id => {
                if now >= started_at + LEASE_TTL {
                    // Late tick past the conservative deadline lower
                    // bound: refuse the doomed Renew locally, End
                    // cleanly, and settle as stale for manual entry.
                    self.error = Some(DaemonControlError::StaleLease);
                    Some(self.issue_end(lease_id))
                } else {
                    Some(self.issue_renewal(lease_id, mode, started_at))
                }
            }
            _ => None,
        }
    }
}

/// Pure lease transitions plus the dedicated-client task runner. The
/// parent owns focus/capture intent and close gating; this type owns
/// the client and the renewal-timer handle for the current attempt.
pub(crate) struct CapturePauseLease {
    machine: LeaseMachine,
    client: Option<Arc<dyn DaemonControlClient + Send + Sync>>,
    timer_handle: Option<iced::task::Handle>,
}

impl Default for CapturePauseLease {
    fn default() -> Self {
        Self::new()
    }
}

impl CapturePauseLease {
    pub(crate) fn new() -> Self {
        Self {
            machine: LeaseMachine::new(),
            client: None,
            timer_handle: None,
        }
    }

    /// Begin recording. Only acts from idle while focused; an
    /// unfocused start is refused outright (no deferred state).
    pub(crate) fn start(&mut self, focused: bool) -> Option<Effect> {
        self.machine.start(focused)
    }

    /// Cancel recording (Escape, page switch, recorder done, focus
    /// loss, or window close requested). Drains any in-flight
    /// Begin/Renew before End.
    pub(crate) fn cancel(&mut self) -> Option<Effect> {
        self.machine.cancel()
    }

    /// Apply a runner reply/tick, stamping the processing instant for
    /// the machine's conservative-deadline checks. Drops the dedicated
    /// client when the transition settles the lease to idle.
    pub(crate) fn apply(&mut self, message: Message) -> Option<Effect> {
        let effect = self.machine.handle(message, Instant::now());
        if self.machine.state == State::Idle {
            self.client = None;
            self.timer_handle = None;
        }
        effect
    }

    /// True only after a Direct Begin was ACKed and before ending
    /// begins. A Relayed ACK never records.
    #[must_use]
    pub(crate) fn is_recording(&self) -> bool {
        self.machine.is_recording()
    }

    /// Phase-active and inside the conservative deadline lower bound
    /// from the last ACKed call's start. The parent gates keyboard
    /// input on this with the event instant, so a UI that hung past
    /// the broker TTL cannot record against an expired pause.
    #[must_use]
    pub(crate) fn is_recording_at(&self, now: Instant) -> bool {
        self.machine.is_recording_at(now)
    }

    /// True when no lease is held and nothing is in flight: the close
    /// gate. False from `start` until `End` (or a failure) settles.
    #[must_use]
    pub(crate) fn settled(&self) -> bool {
        self.machine.settled()
    }

    #[must_use]
    pub(crate) fn status(&self) -> Status {
        self.machine.status()
    }

    /// Launch one effect as an iced task.
    ///
    /// `Begin` creates the dedicated client when the slot is empty
    /// (creation failure is reported as a `BeginFinished` message, so
    /// the machine still settles through the normal path). Any
    /// transport launch aborts the pending renewal timer first; the
    /// timer task itself is stored abortable so `End` aborts it for
    /// real. Transport tasks are never aborted.
    pub(crate) fn effect_task(&mut self, effect: Effect) -> iced::Task<Message> {
        match effect {
            Effect::Begin { seq, lease_id } => {
                if self.client.is_none() {
                    match make_dedicated_client() {
                        Ok(client) => self.client = Some(client),
                        Err(error) => {
                            return iced::Task::done(Message::BeginFinished {
                                seq,
                                lease_id,
                                started_at: Instant::now(),
                                outcome: Err(error),
                            });
                        }
                    }
                }
                self.abort_timer();
                let client = self
                    .client
                    .clone()
                    .expect("Begin effect is issued only with a dedicated client");
                iced::Task::perform(
                    async move { run_begin(client.as_ref(), lease_id) },
                    move |(started_at, outcome)| Message::BeginFinished {
                        seq,
                        lease_id,
                        started_at,
                        outcome,
                    },
                )
            }
            Effect::Renew { seq, lease_id } => {
                self.abort_timer();
                let client = self
                    .client
                    .clone()
                    .expect("Renew effect is issued only with a dedicated client");
                iced::Task::perform(
                    async move { run_renew(client.as_ref(), lease_id) },
                    move |(started_at, outcome)| Message::RenewFinished {
                        seq,
                        lease_id,
                        started_at,
                        outcome,
                    },
                )
            }
            Effect::End { seq, lease_id } => {
                self.abort_timer();
                let client = self
                    .client
                    .clone()
                    .expect("End effect is issued only with a dedicated client");
                iced::Task::perform(
                    async move { run_end(client.as_ref(), lease_id) },
                    move |outcome| Message::EndFinished {
                        seq,
                        lease_id,
                        outcome,
                    },
                )
            }
            Effect::RenewTimer { seq, lease_id } => {
                self.abort_timer();
                let (task, handle) = iced::Task::perform(
                    async move {
                        async_io::Timer::after(RENEW_INTERVAL).await;
                        Instant::now()
                    },
                    move |now| Message::RenewTimerElapsed { seq, lease_id, now },
                )
                .abortable();
                self.timer_handle = Some(handle);
                task
            }
        }
    }

    fn abort_timer(&mut self) {
        if let Some(handle) = self.timer_handle.take() {
            handle.abort();
        }
    }
}

#[cfg(target_os = "linux")]
fn make_dedicated_client() -> Result<Arc<dyn DaemonControlClient + Send + Sync>, DaemonControlError>
{
    Ok(Arc::new(DBusDaemonControlClient::connect_default()?))
}

#[cfg(not(target_os = "linux"))]
fn make_dedicated_client() -> Result<Arc<dyn DaemonControlClient + Send + Sync>, DaemonControlError>
{
    Err(DaemonControlError::UnsupportedOperation)
}

/// Stamp immediately before the call: `started_at + LEASE_TTL` is a
/// lower bound on the broker deadline however long the call takes.
fn run_begin(
    client: &dyn DaemonControlClient,
    lease_id: NonZeroU64,
) -> (Instant, Result<CapturePauseMode, DaemonControlError>) {
    let started_at = Instant::now();
    let outcome = client.begin_capture_pause(std::process::id(), lease_id, LEASE_TTL_MS);
    (started_at, outcome)
}

fn run_renew(
    client: &dyn DaemonControlClient,
    lease_id: NonZeroU64,
) -> (Instant, Result<(), DaemonControlError>) {
    let started_at = Instant::now();
    let outcome = client.renew_capture_pause(lease_id, LEASE_TTL_MS);
    (started_at, outcome)
}

fn run_end(
    client: &dyn DaemonControlClient,
    lease_id: NonZeroU64,
) -> Result<(), DaemonControlError> {
    client.end_capture_pause(lease_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tiler_settings::diagnostics::ActiveLogLevel;

    fn nz(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).expect("test lease id is nonzero")
    }

    fn parts(effect: &Effect) -> (u64, NonZeroU64) {
        match effect {
            Effect::Begin { seq, lease_id }
            | Effect::Renew { seq, lease_id }
            | Effect::End { seq, lease_id }
            | Effect::RenewTimer { seq, lease_id } => (*seq, *lease_id),
        }
    }

    fn begin_finished(
        effect: &Effect,
        started_at: Instant,
        outcome: Result<CapturePauseMode, DaemonControlError>,
    ) -> Message {
        let (seq, lease_id) = parts(effect);
        Message::BeginFinished {
            seq,
            lease_id,
            started_at,
            outcome,
        }
    }

    fn renew_finished(
        effect: &Effect,
        started_at: Instant,
        outcome: Result<(), DaemonControlError>,
    ) -> Message {
        let (seq, lease_id) = parts(effect);
        Message::RenewFinished {
            seq,
            lease_id,
            started_at,
            outcome,
        }
    }

    fn end_finished(effect: &Effect, outcome: Result<(), DaemonControlError>) -> Message {
        let (seq, lease_id) = parts(effect);
        Message::EndFinished {
            seq,
            lease_id,
            outcome,
        }
    }

    fn timer_elapsed(effect: &Effect, now: Instant) -> Message {
        let (seq, lease_id) = parts(effect);
        Message::RenewTimerElapsed { seq, lease_id, now }
    }

    /// Drive a machine to ACKed recording; returns it plus the lease id,
    /// the pending renewal-timer effect, and the Begin call's start
    /// instant (the deadline lower-bound base).
    fn active_machine() -> (LeaseMachine, NonZeroU64, Effect, Instant) {
        let mut machine = LeaseMachine::new();
        let begin = machine.start(true).expect("Begin effect");
        let lease_id = parts(&begin).1;
        let started_at = Instant::now();
        let timer = machine
            .handle(
                begin_finished(&begin, started_at, Ok(CapturePauseMode::Direct)),
                started_at,
            )
            .expect("RenewTimer effect");
        assert!(matches!(timer, Effect::RenewTimer { .. }));
        assert!(machine.is_recording());
        (machine, lease_id, timer, started_at)
    }

    type Calls = Arc<Mutex<Vec<(String, u64, u32)>>>;

    struct FakeClient {
        calls: Calls,
        begin_outcome: Result<CapturePauseMode, DaemonControlError>,
        renew_outcome: Result<(), DaemonControlError>,
        end_outcome: Result<(), DaemonControlError>,
        drops: Arc<AtomicUsize>,
    }

    impl FakeClient {
        fn new() -> Self {
            Self {
                calls: Arc::new(Mutex::new(Vec::new())),
                begin_outcome: Ok(CapturePauseMode::Direct),
                renew_outcome: Ok(()),
                end_outcome: Ok(()),
                drops: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn record(&self, op: &str, lease_id: u64, ttl_ms: u32) {
            self.calls
                .lock()
                .expect("fake call log lock")
                .push((op.to_owned(), lease_id, ttl_ms));
        }
    }

    impl Drop for FakeClient {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl DaemonControlClient for FakeClient {
        fn get_health_snapshot(
            &self,
        ) -> Result<tiler_settings::daemon_control::DaemonHealthSnapshot, DaemonControlError>
        {
            Err(DaemonControlError::Transport)
        }

        fn notify_settings_changed(&self, _revision: u64) -> Result<(), DaemonControlError> {
            Err(DaemonControlError::UnsupportedOperation)
        }

        fn begin_capture_pause(
            &self,
            client_pid: u32,
            lease_id: NonZeroU64,
            ttl_ms: u32,
        ) -> Result<CapturePauseMode, DaemonControlError> {
            self.record(&format!("begin:{client_pid}"), lease_id.get(), ttl_ms);
            self.begin_outcome
        }

        fn renew_capture_pause(
            &self,
            lease_id: NonZeroU64,
            ttl_ms: u32,
        ) -> Result<(), DaemonControlError> {
            self.record("renew", lease_id.get(), ttl_ms);
            self.renew_outcome
        }

        fn end_capture_pause(&self, lease_id: NonZeroU64) -> Result<(), DaemonControlError> {
            self.record("end", lease_id.get(), 0);
            self.end_outcome
        }

        fn set_log_level(
            &self,
            _level: ActiveLogLevel,
        ) -> Result<ActiveLogLevel, DaemonControlError> {
            Err(DaemonControlError::Transport)
        }

        fn get_sanitized_world_summary(&self) -> Result<String, DaemonControlError> {
            Err(DaemonControlError::Transport)
        }

        fn restore_shortcut_preimage(&self) -> Result<(), DaemonControlError> {
            Err(DaemonControlError::Transport)
        }
    }

    fn fake_arc() -> (Arc<FakeClient>, Calls) {
        let fake = Arc::new(FakeClient::new());
        let calls = Arc::clone(&fake.calls);
        (fake, calls)
    }

    fn lease_with_fake(fake: &Arc<FakeClient>) -> CapturePauseLease {
        let mut lease = CapturePauseLease::new();
        let client: Arc<dyn DaemonControlClient + Send + Sync> = fake.clone();
        lease.client = Some(client);
        lease
    }

    /// Start through the wrapper and launch the Begin task (never polled
    /// in unit tests; replies are fed back as messages directly).
    fn started_lease(fake: &Arc<FakeClient>) -> CapturePauseLease {
        let mut lease = lease_with_fake(fake);
        let begin = lease.start(true).expect("Begin effect");
        drop(lease.effect_task(begin));
        lease
    }

    fn pending_seq_lease(machine: &LeaseMachine) -> (u64, NonZeroU64) {
        match machine.state {
            State::Beginning { seq, lease_id }
            | State::ActiveTimer { seq, lease_id, .. }
            | State::ActiveRenew { seq, lease_id, .. }
            | State::EndingAwaitBegin { seq, lease_id }
            | State::EndingAwaitRenew { seq, lease_id }
            | State::EndingAwaitEnd { seq, lease_id } => (seq, lease_id),
            State::Idle => panic!("expected a pending operation"),
        }
    }

    #[test]
    fn begin_ack_gates_recording_and_schedules_renewal_timer() {
        let mut machine = LeaseMachine::new();
        let effect = machine.start(true).expect("Begin effect");
        assert!(matches!(effect, Effect::Begin { .. }));
        assert!(!machine.is_recording(), "no recording before the ACK");
        assert!(matches!(machine.state, State::Beginning { .. }));
        assert!(!machine.settled());
        assert_eq!(machine.status(), Status::Starting);

        let effect = machine
            .handle(
                begin_finished(&effect, Instant::now(), Ok(CapturePauseMode::Direct)),
                Instant::now(),
            )
            .expect("RenewTimer effect");
        assert!(matches!(effect, Effect::RenewTimer { .. }));
        assert!(machine.is_recording());
        assert!(
            matches!(machine.state, State::ActiveTimer { .. }),
            "a scheduled timer is not a transport operation"
        );
        assert!(!machine.settled());
        assert_eq!(
            machine.status(),
            Status::Recording(CapturePauseMode::Direct)
        );
    }

    #[test]
    fn begin_failure_settles_failed_without_retry() {
        let mut machine = LeaseMachine::new();
        let begin = machine.start(true).expect("Begin effect");
        let effect = machine.handle(
            begin_finished(&begin, Instant::now(), Err(DaemonControlError::Transport)),
            Instant::now(),
        );
        assert!(effect.is_none(), "failure must not retry Begin");
        assert!(machine.settled());
        assert!(!machine.is_recording());
        assert_eq!(
            machine.status(),
            Status::Failed(DaemonControlError::Transport)
        );
        assert_eq!(machine.error, Some(DaemonControlError::Transport));

        let duplicate = machine.handle(
            begin_finished(&begin, Instant::now(), Ok(CapturePauseMode::Direct)),
            Instant::now(),
        );
        assert!(duplicate.is_none(), "duplicate reply is stale");
        assert!(machine.settled());
        assert!(!machine.is_recording());
    }

    #[test]
    fn unfocused_start_is_refused_without_deferred_begin() {
        let mut machine = LeaseMachine::new();
        assert!(
            machine.start(false).is_none(),
            "unfocused start must not touch the transport"
        );
        assert!(machine.settled());
        assert_eq!(machine.status(), Status::Idle);

        let effect = machine.start(true).expect("Begin effect");
        assert!(matches!(effect, Effect::Begin { .. }));
        assert!(
            machine.start(true).is_none(),
            "a second start while beginning is a no-op"
        );
        assert!(matches!(machine.state, State::Beginning { .. }));
    }

    #[test]
    fn relayed_ack_ends_cleanly_and_settles_as_protocol_mismatch() {
        let mut machine = LeaseMachine::new();
        let begin = machine.start(true).expect("Begin effect");
        let effect = machine
            .handle(
                begin_finished(&begin, Instant::now(), Ok(CapturePauseMode::Relayed)),
                Instant::now(),
            )
            .expect("End effect");
        assert!(matches!(effect, Effect::End { .. }));
        assert_eq!(parts(&effect).1, parts(&begin).1);
        assert!(!machine.is_recording(), "Relayed never records locally");
        assert_eq!(machine.status(), Status::Ending);
        assert_eq!(machine.error, Some(DaemonControlError::ProtocolMismatch));

        assert!(
            machine
                .handle(end_finished(&effect, Ok(())), Instant::now())
                .is_none()
        );
        assert!(machine.settled());
        assert_eq!(
            machine.status(),
            Status::Failed(DaemonControlError::ProtocolMismatch),
            "manual entry after a clean End"
        );

        // Same outcome when the cancel raced the Relayed ACK.
        let mut machine = LeaseMachine::new();
        let begin = machine.start(true).expect("Begin effect");
        assert!(machine.cancel().is_none());
        let effect = machine
            .handle(
                begin_finished(&begin, Instant::now(), Ok(CapturePauseMode::Relayed)),
                Instant::now(),
            )
            .expect("End effect");
        assert!(matches!(effect, Effect::End { .. }));
        assert!(!machine.is_recording());
        assert!(
            machine
                .handle(end_finished(&effect, Ok(())), Instant::now())
                .is_none()
        );
        assert_eq!(
            machine.status(),
            Status::Failed(DaemonControlError::ProtocolMismatch)
        );
    }

    #[test]
    fn renewal_after_timer_only_when_active() {
        assert_eq!(LEASE_TTL_MS, 10_000);
        assert_eq!(RENEW_INTERVAL, Duration::from_secs(4));
        let (mut machine, _lease_id, timer, started_at) = active_machine();
        let tick_at = started_at + RENEW_INTERVAL;

        let effect = machine
            .handle(timer_elapsed(&timer, tick_at), Instant::now())
            .expect("Renew effect");
        assert!(matches!(effect, Effect::Renew { .. }));
        assert!(machine.is_recording(), "lease stays live during renewal");
        assert!(matches!(machine.state, State::ActiveRenew { .. }));

        let effect = machine
            .handle(renew_finished(&effect, tick_at, Ok(())), tick_at)
            .expect("RenewTimer effect");
        assert!(matches!(effect, Effect::RenewTimer { .. }));
        let next_timer = effect;

        assert!(
            machine
                .handle(timer_elapsed(&timer, tick_at), tick_at)
                .is_none(),
            "the consumed timer tick is stale on second delivery"
        );
        assert!(machine.is_recording());
        let effect = machine
            .handle(
                timer_elapsed(&next_timer, tick_at + RENEW_INTERVAL),
                Instant::now(),
            )
            .expect("Renew effect");
        assert!(matches!(effect, Effect::Renew { .. }));
    }

    #[test]
    fn cancel_ends_active_lease_and_rejects_stale_timer() {
        let (mut machine, _lease_id, timer, started_at) = active_machine();
        let effect = machine.cancel().expect("End effect");
        assert!(matches!(effect, Effect::End { .. }));
        assert!(!machine.is_recording());
        assert!(!machine.settled());
        assert_eq!(machine.status(), Status::Ending);

        assert!(
            machine
                .handle(
                    timer_elapsed(&timer, started_at + RENEW_INTERVAL),
                    started_at + RENEW_INTERVAL,
                )
                .is_none(),
            "cancelled timer must not renew"
        );
        assert!(
            machine
                .handle(end_finished(&effect, Ok(())), Instant::now())
                .is_none()
        );
        assert!(machine.settled());
        assert_eq!(machine.status(), Status::Idle);
    }

    #[test]
    fn cancel_during_begin_ends_only_after_ack() {
        let mut machine = LeaseMachine::new();
        let begin = machine.start(true).expect("Begin effect");
        assert!(
            machine.cancel().is_none(),
            "End must not overtake the in-flight Begin"
        );
        assert!(!machine.settled(), "close gate waits for the Begin reply");
        assert!(matches!(machine.state, State::EndingAwaitBegin { .. }));
        assert!(!machine.is_recording());

        let effect = machine
            .handle(
                begin_finished(&begin, Instant::now(), Ok(CapturePauseMode::Direct)),
                Instant::now(),
            )
            .expect("End effect");
        assert!(matches!(effect, Effect::End { .. }));
        assert_eq!(parts(&effect).1, parts(&begin).1);
        assert!(!machine.is_recording(), "ACK after cancel never records");
        assert!(!machine.settled(), "close gate waits for End");

        assert!(
            machine
                .handle(end_finished(&effect, Ok(())), Instant::now())
                .is_none()
        );
        assert!(machine.settled());
    }

    #[test]
    fn cancel_during_begin_then_begin_error_settles_failed_without_end() {
        let mut machine = LeaseMachine::new();
        let begin = machine.start(true).expect("Begin effect");
        assert!(machine.cancel().is_none());
        let effect = machine.handle(
            begin_finished(&begin, Instant::now(), Err(DaemonControlError::Busy)),
            Instant::now(),
        );
        assert!(
            effect.is_none(),
            "a failed Begin armed nothing to End; dropping the client is the release"
        );
        assert!(machine.settled());
        assert_eq!(machine.status(), Status::Failed(DaemonControlError::Busy));
    }

    #[test]
    fn cancel_during_renew_ends_only_after_renew_reply() {
        let (mut machine, _lease_id, timer, started_at) = active_machine();
        let tick_at = started_at + RENEW_INTERVAL;
        let renew = machine
            .handle(timer_elapsed(&timer, tick_at), tick_at)
            .expect("Renew effect");
        assert!(
            machine.cancel().is_none(),
            "End must not overtake the in-flight Renew"
        );
        assert!(!machine.settled());
        assert!(!machine.is_recording());

        let effect = machine
            .handle(renew_finished(&renew, tick_at, Ok(())), tick_at)
            .expect("End effect");
        assert!(matches!(effect, Effect::End { .. }));
        assert!(
            machine
                .handle(end_finished(&effect, Ok(())), Instant::now())
                .is_none()
        );
        assert!(machine.settled());
    }

    #[test]
    fn cancel_during_renew_then_renew_error_settles_failed_without_end() {
        let (mut machine, _lease_id, timer, started_at) = active_machine();
        let tick_at = started_at + RENEW_INTERVAL;
        let renew = machine
            .handle(timer_elapsed(&timer, tick_at), tick_at)
            .expect("Renew effect");
        assert!(machine.cancel().is_none());
        let effect = machine.handle(
            renew_finished(&renew, tick_at, Err(DaemonControlError::StaleLease)),
            tick_at,
        );
        assert!(effect.is_none());
        assert!(machine.settled());
        assert_eq!(
            machine.status(),
            Status::Failed(DaemonControlError::StaleLease)
        );
    }

    #[test]
    fn stale_replies_are_rejected_while_active() {
        let (mut machine, lease_id, timer, started_at) = active_machine();
        let bogus = nz(999_999);
        for message in [
            Message::BeginFinished {
                seq: 777,
                lease_id: bogus,
                started_at: Instant::now(),
                outcome: Ok(CapturePauseMode::Direct),
            },
            Message::RenewFinished {
                seq: 777,
                lease_id: bogus,
                started_at: Instant::now(),
                outcome: Ok(()),
            },
            Message::EndFinished {
                seq: 777,
                lease_id,
                outcome: Ok(()),
            },
            Message::RenewTimerElapsed {
                seq: 777,
                lease_id,
                now: Instant::now(),
            },
        ] {
            assert!(machine.handle(message, Instant::now()).is_none());
            assert!(
                machine.is_recording(),
                "stale reply must not disturb the lease"
            );
        }
        let effect = machine
            .handle(
                timer_elapsed(&timer, started_at + RENEW_INTERVAL),
                Instant::now(),
            )
            .expect("Renew effect");
        assert!(matches!(effect, Effect::Renew { .. }));
    }

    #[test]
    fn renew_failure_settles_failed_without_retry() {
        let (mut machine, _lease_id, timer, started_at) = active_machine();
        let tick_at = started_at + RENEW_INTERVAL;
        let renew = machine
            .handle(timer_elapsed(&timer, tick_at), tick_at)
            .expect("Renew effect");
        let effect = machine.handle(
            renew_finished(&renew, tick_at, Err(DaemonControlError::Transport)),
            tick_at,
        );
        assert!(
            effect.is_none(),
            "renewal failure must not retry or re-timer"
        );
        assert!(machine.settled());
        assert!(!machine.is_recording());
        assert_eq!(
            machine.status(),
            Status::Failed(DaemonControlError::Transport)
        );
        assert!(
            machine
                .handle(timer_elapsed(&timer, tick_at), tick_at)
                .is_none(),
            "no timer survives a settled failure"
        );
    }

    #[test]
    fn end_failure_still_settles() {
        let (mut machine, _lease_id, _timer, _started_at) = active_machine();
        let effect = machine.cancel().expect("End effect");
        let next = machine.handle(
            end_finished(&effect, Err(DaemonControlError::Transport)),
            Instant::now(),
        );
        assert!(next.is_none(), "End failure must not retry");
        assert!(machine.settled(), "dropping the client releases the peer");
        assert_eq!(
            machine.status(),
            Status::Failed(DaemonControlError::Transport)
        );
    }

    #[test]
    fn lease_ids_are_fresh_per_attempt() {
        let mut machine = LeaseMachine::new();
        let first = machine.start(true).expect("Begin effect");
        let first_lease = parts(&first).1;
        assert!(
            machine
                .handle(
                    begin_finished(&first, Instant::now(), Err(DaemonControlError::Busy),),
                    Instant::now()
                )
                .is_none()
        );
        let second = machine.start(true).expect("Begin effect");
        let (second_seq, second_lease) = parts(&second);
        assert_ne!(second_lease, first_lease);
        assert!(second_seq > parts(&first).0);
    }

    #[test]
    fn runner_helpers_call_client_with_spec_ttl_and_pid() {
        let (fake, calls) = fake_arc();
        let lease_id = nz(42);
        assert_eq!(
            run_begin(fake.as_ref(), lease_id).1,
            Ok(CapturePauseMode::Direct)
        );
        assert_eq!(run_renew(fake.as_ref(), lease_id).1, Ok(()));
        assert_eq!(run_end(fake.as_ref(), lease_id), Ok(()));
        let calls = calls.lock().expect("fake call log lock");
        assert_eq!(
            calls.as_slice(),
            [
                (format!("begin:{}", std::process::id()), 42, LEASE_TTL_MS),
                ("renew".to_owned(), 42, LEASE_TTL_MS),
                ("end".to_owned(), 42, 0),
            ]
        );
    }

    #[test]
    fn runner_serializes_end_after_cancelled_begin_on_same_client() {
        let (fake, calls) = fake_arc();
        let mut machine = LeaseMachine::new();
        let begin = machine.start(true).expect("Begin effect");
        let (begin_seq, lease_id) = parts(&begin);
        assert!(machine.cancel().is_none());

        let (started_at, outcome) = run_begin(fake.as_ref(), lease_id);
        {
            let calls = calls.lock().expect("fake call log lock");
            assert_eq!(
                calls.len(),
                1,
                "End must not be issued before Begin completes"
            );
        }
        let effect = machine
            .handle(
                Message::BeginFinished {
                    seq: begin_seq,
                    lease_id,
                    started_at,
                    outcome,
                },
                Instant::now(),
            )
            .expect("End effect");
        assert!(matches!(effect, Effect::End { .. }));
        let (end_seq, end_lease) = parts(&effect);
        assert_eq!(run_end(fake.as_ref(), end_lease), Ok(()));
        assert!(
            machine
                .handle(
                    Message::EndFinished {
                        seq: end_seq,
                        lease_id: end_lease,
                        outcome: Ok(()),
                    },
                    Instant::now()
                )
                .is_none()
        );
        assert!(machine.settled());
        let calls = calls.lock().expect("fake call log lock");
        assert_eq!(calls.len(), 2);
        assert!(calls[1].0.starts_with("end"));
    }

    #[test]
    fn wrapper_drops_dedicated_client_on_end_and_on_failure() {
        // Graceful end path.
        let (fake, _calls) = fake_arc();
        let drops = Arc::clone(&fake.drops);
        let mut lease = started_lease(&fake);
        assert!(lease.client.is_some());
        let (seq, lease_id) = pending_seq_lease(&lease.machine);
        let timer = lease
            .apply(Message::BeginFinished {
                seq,
                lease_id,
                started_at: Instant::now(),
                outcome: Ok(CapturePauseMode::Direct),
            })
            .expect("RenewTimer effect");
        drop(lease.effect_task(timer));
        assert!(lease.is_recording());
        assert!(lease.client.is_some(), "client lives while recording");
        assert!(lease.timer_handle.is_some(), "timer task is abortable");
        let end = lease.cancel().expect("End effect");
        drop(lease.effect_task(end));
        assert!(matches!(lease.machine.state, State::EndingAwaitEnd { .. }));
        let (seq, lease_id) = pending_seq_lease(&lease.machine);
        let next = lease.apply(Message::EndFinished {
            seq,
            lease_id,
            outcome: Ok(()),
        });
        assert!(next.is_none());
        assert!(lease.settled());
        assert!(
            lease.client.is_none(),
            "dedicated client dropped on End completion"
        );
        drop(fake);
        assert_eq!(drops.load(Ordering::SeqCst), 1, "peer connection released");

        // Failure path.
        let (fake, _calls) = fake_arc();
        let drops = Arc::clone(&fake.drops);
        let mut lease = started_lease(&fake);
        let (seq, lease_id) = pending_seq_lease(&lease.machine);
        let next = lease.apply(Message::BeginFinished {
            seq,
            lease_id,
            started_at: Instant::now(),
            outcome: Err(DaemonControlError::Transport),
        });
        assert!(next.is_none());
        assert!(lease.settled());
        assert_eq!(
            lease.status(),
            Status::Failed(DaemonControlError::Transport),
            "parent renders manual entry from Failed"
        );
        assert!(
            lease.client.is_none(),
            "dedicated client dropped on failure"
        );
        drop(fake);
        assert_eq!(drops.load(Ordering::SeqCst), 1, "peer connection released");
    }

    #[test]
    fn effect_task_end_aborts_pending_renew_timer() {
        let (fake, _calls) = fake_arc();
        let mut lease = started_lease(&fake);
        let (seq, lease_id) = pending_seq_lease(&lease.machine);
        let timer = lease
            .apply(Message::BeginFinished {
                seq,
                lease_id,
                started_at: Instant::now(),
                outcome: Ok(CapturePauseMode::Direct),
            })
            .expect("RenewTimer effect");
        let _task = lease.effect_task(timer);
        let handle = lease
            .timer_handle
            .clone()
            .expect("abortable timer handle stored");
        assert!(!handle.is_aborted());

        let end = lease.cancel().expect("End effect");
        assert!(
            !handle.is_aborted(),
            "pure cancel must not abort; the runner does"
        );
        let _task = lease.effect_task(end);
        assert!(handle.is_aborted(), "launching End aborts the timer task");
        assert!(lease.timer_handle.is_none());
    }

    #[test]
    fn recording_gate_uses_last_acked_call_start() {
        assert_eq!(LEASE_TTL, Duration::from_secs(10));
        let (mut machine, _lease_id, timer, started_at) = active_machine();
        assert!(machine.is_recording_at(started_at));
        assert!(machine.is_recording_at(started_at + LEASE_TTL - Duration::from_secs(1)));
        assert!(
            !machine.is_recording_at(started_at + LEASE_TTL),
            "the lower-bound deadline itself is already stale"
        );
        assert!(!machine.is_recording_at(started_at + LEASE_TTL + Duration::from_secs(1)));
        assert!(
            machine.is_recording(),
            "phase-only recording stays true for the view"
        );

        // In-flight Renew still gates on the last ACKed start.
        let tick_at = started_at + RENEW_INTERVAL;
        let renew = machine
            .handle(timer_elapsed(&timer, tick_at), tick_at)
            .expect("Renew effect");
        assert!(!machine.is_recording_at(started_at + LEASE_TTL));

        // A successful Renew re-bases the bound on its own start.
        let renew_started_at = started_at + RENEW_INTERVAL;
        let effect = machine
            .handle(
                renew_finished(&renew, renew_started_at, Ok(())),
                renew_started_at,
            )
            .expect("RenewTimer effect");
        assert!(matches!(effect, Effect::RenewTimer { .. }));
        assert!(machine.is_recording_at(renew_started_at + LEASE_TTL - Duration::from_secs(1)));
        assert!(!machine.is_recording_at(renew_started_at + LEASE_TTL));

        let mut idle = LeaseMachine::new();
        assert!(!idle.is_recording_at(Instant::now()));
        assert!(idle.cancel().is_none());
    }

    #[test]
    fn late_timer_tick_ends_as_stale_without_renew() {
        // Just inside the bound the tick still renews.
        let (mut timely, _lease_id, timer, started_at) = active_machine();
        let timely_effect = timely
            .handle(
                timer_elapsed(&timer, started_at + LEASE_TTL - Duration::from_secs(1)),
                Instant::now(),
            )
            .expect("Renew effect");
        assert!(matches!(timely_effect, Effect::Renew { .. }));

        // At the bound the tick is refused locally: explicit End, no
        // Renew call, settling as stale for manual entry.
        let (mut machine, _lease_id, timer, started_at) = active_machine();
        let effect = machine
            .handle(
                timer_elapsed(&timer, started_at + LEASE_TTL),
                Instant::now(),
            )
            .expect("End effect");
        assert!(matches!(effect, Effect::End { .. }));
        assert!(!machine.is_recording());
        assert!(!machine.is_recording_at(started_at + LEASE_TTL));
        assert_eq!(machine.error, Some(DaemonControlError::StaleLease));

        assert!(
            machine
                .handle(end_finished(&effect, Ok(())), Instant::now())
                .is_none()
        );
        assert!(machine.settled());
        assert_eq!(
            machine.status(),
            Status::Failed(DaemonControlError::StaleLease)
        );
    }

    #[test]
    fn begin_ack_processed_at_deadline_ends_as_stale_without_recording() {
        // Just inside the bound the ACK still records and arms renewal.
        let mut timely = LeaseMachine::new();
        let begin = timely.start(true).expect("Begin effect");
        let started_at = Instant::now();
        let timely_effect = timely
            .handle(
                begin_finished(&begin, started_at, Ok(CapturePauseMode::Direct)),
                started_at + LEASE_TTL - Duration::from_secs(1),
            )
            .expect("RenewTimer effect");
        assert!(matches!(timely_effect, Effect::RenewTimer { .. }));
        assert!(timely.is_recording());

        // At the bound the ACK is stale: End as StaleLease, no timer,
        // never Recording. A non-matching late ACK stays rejected.
        let mut machine = LeaseMachine::new();
        let begin = machine.start(true).expect("Begin effect");
        let lease_id = parts(&begin).1;
        let started_at = Instant::now();
        assert!(
            machine
                .handle(
                    Message::BeginFinished {
                        seq: 777,
                        lease_id,
                        started_at,
                        outcome: Ok(CapturePauseMode::Direct),
                    },
                    started_at + LEASE_TTL,
                )
                .is_none(),
            "non-matching late ACK must not end the lease as stale"
        );
        assert!(!machine.is_recording());
        assert_eq!(machine.status(), Status::Starting);
        assert_eq!(machine.error, None);

        let effect = machine
            .handle(
                begin_finished(&begin, started_at, Ok(CapturePauseMode::Direct)),
                started_at + LEASE_TTL,
            )
            .expect("End effect");
        assert!(matches!(effect, Effect::End { .. }));
        assert_eq!(parts(&effect).1, lease_id);
        assert!(
            !machine.is_recording(),
            "late ACK must never show Recording"
        );
        assert!(!machine.is_recording_at(started_at + LEASE_TTL));
        assert!(!machine.settled());
        assert_eq!(machine.status(), Status::Ending);
        assert_eq!(machine.error, Some(DaemonControlError::StaleLease));

        assert!(
            machine
                .handle(end_finished(&effect, Ok(())), started_at + LEASE_TTL)
                .is_none()
        );
        assert!(machine.settled());
        assert_eq!(
            machine.status(),
            Status::Failed(DaemonControlError::StaleLease)
        );
    }

    #[test]
    fn renew_ack_processed_at_deadline_ends_as_stale_without_recording() {
        // Just inside the bound the ACK still re-arms renewal.
        let (mut timely, _lease_id, timer, started_at) = active_machine();
        let tick_at = started_at + RENEW_INTERVAL;
        let renew = timely
            .handle(timer_elapsed(&timer, tick_at), tick_at)
            .expect("Renew effect");
        let timely_effect = timely
            .handle(
                renew_finished(&renew, tick_at, Ok(())),
                tick_at + LEASE_TTL - Duration::from_secs(1),
            )
            .expect("RenewTimer effect");
        assert!(matches!(timely_effect, Effect::RenewTimer { .. }));
        assert!(timely.is_recording());

        // At the bound: End as StaleLease, no new timer, no longer
        // Recording. A non-matching late ACK stays rejected.
        let (mut machine, _lease_id, timer, started_at) = active_machine();
        let tick_at = started_at + RENEW_INTERVAL;
        let renew = machine
            .handle(timer_elapsed(&timer, tick_at), tick_at)
            .expect("Renew effect");
        assert!(machine.is_recording(), "live while renewal is in flight");
        let (_seq, lease_id) = parts(&renew);
        assert!(
            machine
                .handle(
                    Message::RenewFinished {
                        seq: 777,
                        lease_id,
                        started_at: tick_at,
                        outcome: Ok(()),
                    },
                    tick_at + LEASE_TTL,
                )
                .is_none(),
            "non-matching late ACK must not end the lease as stale"
        );
        assert!(machine.is_recording());
        assert_eq!(machine.error, None);

        let effect = machine
            .handle(renew_finished(&renew, tick_at, Ok(())), tick_at + LEASE_TTL)
            .expect("End effect");
        assert!(matches!(effect, Effect::End { .. }));
        assert_eq!(parts(&effect).1, lease_id);
        assert!(
            !machine.is_recording(),
            "late Renew ACK must not stay Recording"
        );
        assert!(!machine.settled());
        assert_eq!(machine.status(), Status::Ending);
        assert_eq!(machine.error, Some(DaemonControlError::StaleLease));

        assert!(
            machine
                .handle(end_finished(&effect, Ok(())), tick_at + LEASE_TTL)
                .is_none()
        );
        assert!(machine.settled());
        assert_eq!(
            machine.status(),
            Status::Failed(DaemonControlError::StaleLease)
        );
    }
}
