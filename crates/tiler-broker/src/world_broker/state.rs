//! Retained broker state, construction, and lifecycle.
//!
//! The sole [`WorldBroker`] holds the core engine, the broker-minted
//! sequencing namespace, and every bounded retention map. Route modules own
//! the behaviors; this module owns the data definition and its reset rules.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use tiler_protocol::world_protocol::{WORLD_MAX_REPLY_BYTES, WorldEngine};

use crate::broker_log::BrokerLog;
use crate::host::Host;
use crate::host::kde::GestureLane;

use super::WorldBroker;
use super::summary::BrokerCallSummary;

/// Broker wire contract version (equals the core/world protocol version).
pub const BROKER_VERSION: u32 = 4;
/// FIFO cap for commands awaiting the next actuator capture.
pub const MAX_PENDING_COMMANDS: usize = 128;
/// Cap for settled terminal results awaiting collection (oldest evicted).
pub const MAX_SETTLED_RESULTS: usize = 1024;
/// Cap for distinct command clients (fail-closed past it, never forget a
/// high-water and risk re-execution).
pub const MAX_COMMAND_CLIENTS: usize = 1024;

/// Stamp keys other than the version derived from the envelope. Carrying
/// any of them inside the capture facts refuses as `unknown-field`.
pub(super) const BROKER_KEYS: [&str; 8] = [
    "adapter",
    "gen",
    "obs",
    "reqSeq",
    "req",
    "cmdSeq",
    "command",
    "monotonicMs",
];

/// Terminal dispatch failure: oversize envelopes fail closed, everything
/// else is an in-band JSON body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerError {
    Oversized,
    InvalidReply(&'static str),
    Rotate,
}

/// Cap for remembered per-source bound capture outcomes (accepted replies
/// and in-band rejections alike). Oldest-first eviction: evicted sources
/// lose replay and refuse as stale through the sequence floor.
pub const MAX_REMEMBERED_SOURCES: usize = 1024;
/// Combined byte cap for exact retained request + bound reply payloads in
/// `responses`, enforced alongside `MAX_REMEMBERED_SOURCES`.
pub const MAX_REMEMBERED_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// One queued external command awaiting the next fresh capture.
/// Commands park here in FIFO order until one capture drains the whole
/// batch; pre-ready filings wait for the first usable capture the same
/// way.
#[derive(Debug, Clone)]
pub(super) struct QueuedCommand {
    pub(super) sender: String,
    pub(super) client: String,
    pub(super) client_cmd: String,
    pub(super) global_seq: u64,
    pub(super) command: tiler_core::world_report::WorldCommand,
    /// Optional renderer proof carried alongside the command on the
    /// queue envelope; `None` is proofless, never synthesised.
    pub(super) renderer_input: Option<tiler_core::world_report::RendererInput>,
    pub(super) suppress_orphan_result: bool,
}

impl QueuedCommand {
    /// Sender-bound settlement key: no cross-sender aliasing.
    pub(super) fn key(&self) -> (String, String, String) {
        (
            self.sender.clone(),
            self.client.clone(),
            self.client_cmd.clone(),
        )
    }
}

/// Terminal settlement of one dispatched command: success carries the core
/// result (possibly null when the snapshot alone is the outcome); semantic
/// rejection carries the explicit core kind/message (never a null result
/// masquerading as success).
#[derive(Debug, Clone)]
pub(super) enum Settlement {
    Ready {
        global_seq: u64,
        result: serde_json::Value,
    },
    Failed {
        global_seq: u64,
        kind: String,
        message: String,
    },
}

impl Settlement {
    pub(super) fn global_seq(&self) -> u64 {
        match self {
            Settlement::Ready { global_seq, .. } | Settlement::Failed { global_seq, .. } => {
                *global_seq
            }
        }
    }
}

/// One remembered per-source capture outcome: the exact envelope bytes, the
/// exact bound reply bytes (accepted or rejected), and the typed call
/// metadata built at the original decision point. Replay returns the same
/// bytes and the retained metadata, never a re-derivation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RememberedResponse {
    pub(super) request: Vec<u8>,
    pub(super) reply: String,
    pub(super) summary: BrokerCallSummary,
}

/// Exact accepted metadata retained alongside the cached projection body so
/// read calls never reparse the wire JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BrokerPresentationMeta {
    pub(super) state_revision: u64,
    pub(super) observation_seq: u64,
}

/// Authenticated sender namespace: the D-Bus unique name of the caller when
/// it looks like one (`:1.42` shape), otherwise any non-empty bounded opaque
/// token (alphanumeric plus `:`, `-`, `_`, `.`, at most 128 bytes) such as a
/// queue-client id carried over a local test transport. Empty, overlong, or
/// out-of-alphabet senders fail closed as unauthorized.
pub(super) fn valid_sender(sender: &str) -> Option<String> {
    if sender.is_empty() || sender.len() > 128 {
        return None;
    }
    if !sender
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b':' || b == b'-' || b == b'_' || b == b'.')
    {
        return None;
    }
    Some(sender.to_owned())
}

/// Bounded canonical decimal `u64` string (mirrors the codec gate: JSON
/// numbers, signs, leading zeros, and overflow refuse).
#[must_use]
pub fn is_canonical_u64(text: &str) -> bool {
    if text.is_empty() || text.len() > 20 {
        return false;
    }
    if text == "0" {
        return true;
    }
    let mut bytes = text.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_digit() && first != b'0' => {}
        _ => return false,
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if text.len() == 20 && text > u64::MAX.to_string().as_str() {
        return false;
    }
    true
}

impl WorldBroker {
    /// Fresh sole broker for the default host: new core generation seed (the
    /// Linux route; no stale per-output alignment option exists in core).
    #[must_use]
    pub fn new() -> Self {
        Self::with_host(Host::default())
    }

    /// Fresh sole broker for the selected host. The host gates the KDE-only
    /// gesture capture lane; other hosts never enter it.
    #[must_use]
    pub fn with_host(host: Host) -> Self {
        Self::fresh(host)
    }

    fn fresh(host: Host) -> Self {
        let generation = crate::world_service::mint_core_generation();
        // Host-default settings seed: GNOME's border radius default
        // is 10 (its schema default), not the shared catalog 6.
        // Seeded values only fill snapshots that omit/refuse the
        // field; saved values always overwrite.
        let mut settings = tiler_core::settings_state::SettingsState::default();
        if host == Host::Gnome {
            settings.seed_float_default(
                tiler_core::settings_catalog::FIELD_BORDER_RADIUS,
                crate::host::GNOME_BORDER_RADIUS_DEFAULT,
            );
        }
        let engine = WorldEngine::new_with_settings(&generation, settings)
            .expect("minted generation is valid");
        let generation_token: Arc<str> = Arc::from(generation.as_str());
        Self {
            engine,
            log: BrokerLog::default(),
            generation_token,
            clock_base: Instant::now(),
            next_observation_seq: 1,
            next_request_seq: 1,
            next_command_seq: 1,
            pending: VecDeque::new(),
            highwater: HashMap::new(),
            settled: HashMap::new(),
            settled_order: VecDeque::new(),
            retired: HashMap::new(),
            retired_order: VecDeque::new(),
            presentation: None,
            presentation_meta: None,
            diagnostics_input: None,
            diagnostics_json: None,
            presentation_covered: None,
            capture_lifetime: None,
            source_floor: 0,
            #[cfg(test)]
            test_reply_fault: None,
            watermarks: HashMap::new(),
            host,
            gesture_lane: GestureLane::for_host(host),
            responses: HashMap::new(),
            response_order: VecDeque::new(),
            response_bytes: 0,
            wake_epoch: 0,
            waiter: None,
            wait_ready: None,
            #[cfg(test)]
            max_reply_bytes_override: None,
        }
    }

    pub(crate) fn set_log(&mut self, log: BrokerLog) {
        self.log = log;
    }

    pub(crate) fn log(&self) -> &BrokerLog {
        &self.log
    }

    #[cfg(test)]
    pub(crate) fn set_reply_fault_for_test(
        &mut self,
        fault: fn(&mut tiler_core::world_report::WorldReplyV4),
    ) {
        self.test_reply_fault = Some(fault);
    }

    #[cfg(test)]
    pub(crate) fn set_max_reply_bytes_for_test(&mut self, limit: usize) {
        self.max_reply_bytes_override = Some(limit);
    }

    #[cfg(test)]
    pub(crate) fn reverse_pending_for_test(&mut self) {
        let mut reversed = std::collections::VecDeque::with_capacity(self.pending.len());
        while let Some(item) = self.pending.pop_back() {
            reversed.push_back(item);
        }
        self.pending = reversed;
    }

    #[cfg(test)]
    pub(crate) fn requeue_consumed_for_test(
        &mut self,
        sender: &str,
        client: &str,
        client_cmd: &str,
        global_seq: u64,
        command: tiler_core::world_report::WorldCommand,
    ) {
        self.pending.push_back(QueuedCommand {
            sender: sender.to_owned(),
            client: client.to_owned(),
            client_cmd: client_cmd.to_owned(),
            global_seq,
            command,
            renderer_input: None,
            suppress_orphan_result: false,
        });
    }

    #[cfg(test)]
    pub(crate) fn push_inadmissible_for_test(
        &mut self,
        sender: &str,
        client: &str,
        client_cmd: &str,
        command: tiler_core::world_report::WorldCommand,
    ) {
        let global_seq = self.next_command_seq;
        self.next_command_seq = self.next_command_seq.saturating_add(1);
        self.pending.push_back(QueuedCommand {
            sender: sender.to_owned(),
            client: client.to_owned(),
            client_cmd: client_cmd.to_owned(),
            global_seq,
            command,
            renderer_input: None,
            suppress_orphan_result: false,
        });
    }

    #[cfg(test)]
    pub(crate) fn gesture_lane_debug(&self) -> String {
        format!("{:?}", self.gesture_lane)
    }

    pub(super) fn final_reply_max_bytes(&self) -> usize {
        #[cfg(test)]
        if let Some(limit) = self.max_reply_bytes_override {
            return limit;
        }
        WORLD_MAX_REPLY_BYTES
    }

    /// Replace backend state under a fresh generation (poison or
    /// counter exhaustion). Queued and settled command state drops with the
    /// old namespace; issuers re-establish after re-discovery. A displaced
    /// parked waiter wakes immediately with generation-mismatch against the
    /// fresh generation instead of sleeping out its lease.
    pub fn rotate(&mut self) {
        let host = self.host;
        let displaced = self.take_parked_waiter();
        let log = self.log.clone();
        *self = Self::fresh(host);
        self.log = log;
        if let Some(waiter) = displaced {
            self.complete_displaced(waiter);
        }
    }

    /// Serving core generation (the handshake binding; core owns it).
    #[must_use]
    pub fn generation(&self) -> &str {
        self.engine.core_generation()
    }

    /// Service-owned monotonic clock in milliseconds since broker
    /// construction (arbitrary process epoch, never wall-clock). Saturates
    /// rather than wrapping.
    #[must_use]
    pub fn monotonic_ms(&self) -> u64 {
        self.clock_base
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX)
    }
}

impl WorldBroker {
    pub(super) fn take_observation_seq(&mut self) -> Result<u64, BrokerError> {
        let seq = self.next_observation_seq;
        self.next_observation_seq = seq.checked_add(1).ok_or(BrokerError::Rotate)?;
        Ok(seq)
    }

    pub(super) fn take_request_seq(&mut self) -> Result<u64, BrokerError> {
        let seq = self.next_request_seq;
        self.next_request_seq = seq.checked_add(1).ok_or(BrokerError::Rotate)?;
        Ok(seq)
    }

    pub(super) fn take_command_seq(&mut self) -> Result<u64, BrokerError> {
        let seq = self.next_command_seq;
        self.next_command_seq = seq.checked_add(1).ok_or(BrokerError::Rotate)?;
        Ok(seq)
    }
}

impl WorldBroker {
    /// Remember one per-source bound capture outcome (accepted bound reply
    /// or bound in-band rejection) keyed by exact envelope bytes. Bounded
    /// oldest-first eviction by both `MAX_REMEMBERED_SOURCES` and
    /// `MAX_REMEMBERED_RESPONSE_BYTES`: evicted sources lose replay and refuse
    /// as stale through the sequence floor, never re-dispatching forgotten
    /// facts. A pair exceeding `MAX_REMEMBERED_RESPONSE_BYTES` is never
    /// copied or retained.
    pub(super) fn remember_response(
        &mut self,
        source: &str,
        bytes: &[u8],
        reply: &str,
        summary: &BrokerCallSummary,
    ) {
        let Some(pair_bytes) = bytes.len().checked_add(reply.len()) else {
            return;
        };
        if pair_bytes > MAX_REMEMBERED_RESPONSE_BYTES {
            return;
        }
        if let Some(prior) = self.responses.remove(source) {
            let prior_bytes = prior
                .request
                .len()
                .checked_add(prior.reply.len())
                .expect("retained pair_bytes fits usize");
            self.response_bytes = self
                .response_bytes
                .checked_sub(prior_bytes)
                .expect("response_bytes covers retained entry");
            self.response_order.retain(|item| item != source);
        }
        while self.responses.len() >= MAX_REMEMBERED_SOURCES
            || self
                .response_bytes
                .checked_add(pair_bytes)
                .is_none_or(|total| total > MAX_REMEMBERED_RESPONSE_BYTES)
        {
            let oldest = self
                .response_order
                .pop_front()
                .expect("response_order non-empty while responses exceeds cap");
            let evicted = self
                .responses
                .remove(&oldest)
                .expect("response_order key present in responses");
            let evicted_bytes = evicted
                .request
                .len()
                .checked_add(evicted.reply.len())
                .expect("retained pair_bytes fits usize");
            self.response_bytes = self
                .response_bytes
                .checked_sub(evicted_bytes)
                .expect("response_bytes covers retained entry");
        }
        self.response_order.push_back(source.to_owned());
        self.responses.insert(
            source.to_owned(),
            RememberedResponse {
                request: bytes.to_vec(),
                reply: reply.to_owned(),
                summary: summary.clone(),
            },
        );
        self.response_bytes = self
            .response_bytes
            .checked_add(pair_bytes)
            .expect("response_bytes prechecked against MAX_REMEMBERED_RESPONSE_BYTES");
    }
}

impl Default for WorldBroker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiler_core::settings_catalog::{DEFAULT_CATALOG_BORDER_RADIUS, FIELD_BORDER_RADIUS};
    use tiler_core::settings_state::EffectiveSetting;

    #[test]
    fn gnome_host_seeds_border_radius_ten_kde_keeps_catalog_default() {
        let gnome = WorldBroker::with_host(Host::Gnome);
        assert_eq!(
            gnome.engine.settings().effective[FIELD_BORDER_RADIUS],
            EffectiveSetting::Float(10.0),
            "GNOME broker construction seeds the schema default 10"
        );
        let kde = WorldBroker::with_host(Host::Kde);
        assert_eq!(
            kde.engine.settings().effective[FIELD_BORDER_RADIUS],
            EffectiveSetting::Float(DEFAULT_CATALOG_BORDER_RADIUS),
            "KDE keeps the shared catalog default"
        );
    }
}
