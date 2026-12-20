//! External command filing, terminal-result collection, and settlement.
//!
//! Commands park in the single FIFO and drain as one batch into the next
//! fresh capture. Settlements are bounded and re-served verbatim; forgotten
//! identities never re-execute, and a proved-lost sender retires only its
//! own namespace.

use std::collections::{HashMap, VecDeque};

use tiler_protocol::world_protocol::{
    WORLD_MAX_REQUEST_BYTES, decode_command_value_v4, decode_queue_entry_proof_v4,
};

use super::WorldBroker;
use super::state::{
    BrokerError, MAX_COMMAND_CLIENTS, MAX_PENDING_COMMANDS, MAX_SETTLED_RESULTS, QueuedCommand,
    Settlement, valid_sender,
};
use super::summary::{
    BrokerCall, BrokerCallSummary, BrokerOutcome, BrokerReason, BrokerRoute, BrokerSignalKind,
};
use super::wire::{
    ParsedQueueRequest, encode_result_value, parse_queue_request, parse_take_request, queue_reply,
    take_duplicate_reply, take_pending_reply, take_settlement_reply,
};

impl WorldBroker {
    /// Settle one drained batch command terminally without queue motion
    /// (the batch snapshot already left `pending`): ready carries the core
    /// result, failed carries the explicit rejection kind/message. Each
    /// settlement advances the wake epoch and completes a parked waiter
    /// while work remains.
    fn advance_wake_after_drain(&mut self) {
        self.wake_epoch = self
            .wake_epoch
            .checked_add(1)
            .expect("wake_epoch prechecked before adoption");
        self.complete_waiter_if_work();
    }

    fn settle_drained_infallible(&mut self, queued: &QueuedCommand, settlement: Settlement) {
        if !queued.suppress_orphan_result {
            self.insert_settlement(queued.key(), settlement);
        }
        self.advance_wake_after_drain();
    }

    /// Settle one drained FIFO batch from the core per-command settlements.
    /// Every drained entry with a matching settlement settles terminally: a
    /// typed `Rejected` result fails with the core kind (never a null
    /// result masquerading as success), any other result readies with the
    /// encoded outcome. Drained entries without a settlement were never
    /// executed and repark at the head in order (see `repark_batch`).
    #[cfg(test)]
    pub(super) fn settle_batch(
        &mut self,
        drained: &VecDeque<QueuedCommand>,
        dispositions: &[tiler_core::world_report::BatchDisposition],
    ) -> Result<(), BrokerError> {
        let issued_count = drained
            .iter()
            .filter(|q| {
                dispositions.iter().any(|d| {
                    d.seq == q.global_seq
                        && matches!(
                            d.disposition,
                            tiler_core::world_report::CommandDisposition::Executed(_)
                                | tiler_core::world_report::CommandDisposition::Refused(_)
                                | tiler_core::world_report::CommandDisposition::RedundantDetached(
                                    _,
                                )
                                | tiler_core::world_report::CommandDisposition::AlreadyConsumed
                        )
                })
            })
            .count() as u64;
        if self.wake_epoch.checked_add(issued_count).is_none() {
            return Err(BrokerError::Rotate);
        }
        self.settle_batch_infallible(drained, dispositions);
        Ok(())
    }

    pub(super) fn settle_batch_infallible(
        &mut self,
        drained: &VecDeque<QueuedCommand>,
        dispositions: &[tiler_core::world_report::BatchDisposition],
    ) {
        let mut by_seq: HashMap<u64, &tiler_core::world_report::CommandDisposition> =
            HashMap::new();
        for item in dispositions {
            by_seq.insert(item.seq, &item.disposition);
        }
        let mut repark: Vec<QueuedCommand> = Vec::new();
        for queued in drained {
            let Some(disposition) = by_seq.get(&queued.global_seq) else {
                repark.push(queued.clone());
                continue;
            };
            match disposition {
                tiler_core::world_report::CommandDisposition::NotRun => {
                    repark.push(queued.clone());
                }
                _ if queued.suppress_orphan_result => {
                    self.advance_wake_after_drain();
                }
                tiler_core::world_report::CommandDisposition::Executed(result) => match result {
                    Some(tiler_core::world_report::CommandResult::Rejected { kind }) => {
                        let kind_str = kind.as_str();
                        self.settle_drained_infallible(
                            queued,
                            Settlement::Failed {
                                global_seq: queued.global_seq,
                                kind: kind_str.to_owned(),
                                message: kind_str.to_owned(),
                            },
                        );
                    }
                    other => {
                        self.settle_drained_infallible(
                            queued,
                            Settlement::Ready {
                                global_seq: queued.global_seq,
                                result: encode_result_value(other),
                            },
                        );
                    }
                },
                tiler_core::world_report::CommandDisposition::RedundantDetached(_) => {
                    self.settle_drained_infallible(
                        queued,
                        Settlement::Ready {
                            global_seq: queued.global_seq,
                            result: encode_result_value(&None),
                        },
                    );
                }
                tiler_core::world_report::CommandDisposition::Refused(kind) => {
                    let kind_str = kind.as_str();
                    self.settle_drained_infallible(
                        queued,
                        Settlement::Failed {
                            global_seq: queued.global_seq,
                            kind: kind_str.to_owned(),
                            message: kind_str.to_owned(),
                        },
                    );
                }
                tiler_core::world_report::CommandDisposition::AlreadyConsumed => {
                    let key = queued.key();
                    let prior = self
                        .settled
                        .get(&key)
                        .cloned()
                        .or_else(|| self.retired.get(&key).cloned())
                        .expect("AlreadyConsumed prior result prechecked before adoption");
                    self.settle_drained_infallible(queued, prior);
                }
            }
        }
        self.repark_batch_vec(repark);
    }

    /// Repark drained-but-unexecuted commands at the head in FIFO order,
    /// ahead of arrivals filed during this dispatch, so nothing parked is
    /// ever silently lost (pre-ready bootstrap, whole-capture refusal, or a
    /// defensive duplicate/consumed verdict).
    pub(super) fn repark_batch(&mut self, drained: VecDeque<QueuedCommand>) {
        self.repark_batch_vec(drained.into_iter().collect());
    }

    /// Ordered head-repark worker for one unexecuted batch remainder.
    fn repark_batch_vec(&mut self, repark: Vec<QueuedCommand>) {
        for queued in repark.into_iter().rev() {
            self.pending.push_front(queued);
        }
    }

    /// Body-only projection of [`Self::queue_command_call`].
    pub fn queue_command(&mut self, sender: &str, request: &str) -> Result<String, BrokerError> {
        self.queue_command_call(sender, request)
            .map(|call| call.body)
    }

    /// File one external command with typed metadata. Duplicates at or below
    /// the per-sender per-client high-water never re-execute; new commands
    /// take the next global sequence and park for the next fresh capture,
    /// which drains the whole FIFO in one batch. The `sender` is the
    /// authenticated D-Bus unique name: the client namespace binds it, so one
    /// sender can never move another's high-water. The request's generation
    /// binds before any high-water or queue state is touched: a stale
    /// generation refuses as generation-mismatch, so a delayed call from a
    /// superseded lifetime can never file an old intent into the new world.
    pub fn queue_command_call(
        &mut self,
        sender: &str,
        request: &str,
    ) -> Result<BrokerCall, BrokerError> {
        if request.len() > WORLD_MAX_REQUEST_BYTES {
            return Err(BrokerError::Oversized);
        }
        let sender = match valid_sender(sender) {
            Some(sender) => sender,
            None => {
                return Ok(self.route_error_call(
                    BrokerRoute::Queue,
                    "unauthorized",
                    "unauthorized",
                ));
            }
        };
        let parsed = match parse_queue_request(request) {
            Ok(parsed) => parsed,
            Err((kind, message)) => {
                return Ok(self.route_error_call(BrokerRoute::Queue, kind, message));
            }
        };
        let ParsedQueueRequest {
            generation,
            client,
            client_cmd,
            command: command_value,
            proof: proof_value,
        } = parsed;
        if generation != self.generation() {
            return Ok(self.route_error_call(
                BrokerRoute::Queue,
                "generation-mismatch",
                "generation mismatch",
            ));
        }
        if self.phase_blocked() {
            return Ok(self.route_error_call(
                BrokerRoute::Queue,
                super::KIND_LIFECYCLE_UNAVAILABLE,
                super::MSG_LIFECYCLE_UNAVAILABLE,
            ));
        }
        let Ok(command) = decode_command_value_v4(&command_value) else {
            return Ok(self.route_error_call(
                BrokerRoute::Queue,
                "snapshot-invalid",
                "command-invalid",
            ));
        };
        let Ok(renderer_input) = decode_queue_entry_proof_v4(proof_value.as_ref()) else {
            return Ok(self.route_error_call(
                BrokerRoute::Queue,
                "snapshot-invalid",
                "command-invalid",
            ));
        };
        let namespace = (sender.clone(), client.clone());
        let mark = self.highwater.get(&namespace).copied().unwrap_or(0);
        if client_cmd <= mark {
            let key = (sender.clone(), client.clone(), client_cmd.to_string());
            let global = self
                .pending
                .iter()
                .find(|q| q.key() == key)
                .map(|q| q.global_seq)
                .or_else(|| self.settled.get(&key).map(Settlement::global_seq))
                .or_else(|| self.retired.get(&key).map(Settlement::global_seq));
            let body = queue_reply(
                "duplicate",
                self.generation(),
                &client,
                &client_cmd.to_string(),
                global,
            );
            let mut summary = BrokerCallSummary::new(
                BrokerRoute::Queue,
                BrokerOutcome::Duplicate,
                self.generation_token.clone(),
            );
            summary.command_seq = global;
            return Ok(BrokerCall::new(body, summary));
        }
        if self.pending.len() >= MAX_PENDING_COMMANDS
            || (self.highwater.len() >= MAX_COMMAND_CLIENTS
                && !self.highwater.contains_key(&namespace))
        {
            return Ok(self.route_error_call(
                BrokerRoute::Queue,
                "queue-full",
                "command queue is full",
            ));
        }
        let global_seq = self.take_command_seq()?;
        let client_cmd_text = client_cmd.to_string();
        self.highwater.insert(namespace, client_cmd);
        self.pending.push_back(QueuedCommand {
            sender,
            client: client.clone(),
            client_cmd: client_cmd_text.clone(),
            global_seq,
            renderer_input,
            command,
            suppress_orphan_result: false,
        });
        // Queue-only: the command parks here. The wire outcome stays
        // `queued`; the take lane serves the terminal result after the next
        // fresh capture drains the batch.
        // A newly queued command advances the wake epoch and completes a
        // parked waiter: the actuator's follow-up capture drains it.
        self.take_wake_epoch()?;
        self.complete_waiter_if_work();
        let body = queue_reply(
            "queued",
            self.generation(),
            &client,
            &client_cmd_text,
            Some(global_seq),
        );
        let summary = BrokerCallSummary::new(
            BrokerRoute::Queue,
            BrokerOutcome::Queued,
            self.generation_token.clone(),
        )
        .with_command_seq(global_seq)
        .with_signal(BrokerSignalKind::CommandQueued, global_seq);
        Ok(BrokerCall::new(body, summary))
    }

    /// Body-only projection of [`Self::take_result_call`].
    pub fn take_result(&mut self, sender: &str, request: &str) -> Result<String, BrokerError> {
        self.take_result_call(sender, request).map(|call| call.body)
    }

    /// Collect one settled terminal result with typed metadata. Pending
    /// commands report `pending`; settled commands report `ready` (with the
    /// core result) or `failed` (with the explicit rejection kind/message),
    /// re-served verbatim while the bounded memory holds them so a lost take
    /// reply never loses the outcome and replays never touch effects;
    /// forgotten keys report `duplicate` (never re-execute); unknown keys
    /// reject. The `sender` binds the namespace: cross-sender collection
    /// rejects as unknown. The request's generation binds before any
    /// settlement or high-water access: a stale generation refuses as
    /// generation-mismatch, so a delayed take from a superseded lifetime can
    /// never collect (or clear) another world's outcome.
    pub fn take_result_call(
        &mut self,
        sender: &str,
        request: &str,
    ) -> Result<BrokerCall, BrokerError> {
        if request.len() > WORLD_MAX_REQUEST_BYTES {
            return Err(BrokerError::Oversized);
        }
        let sender = match valid_sender(sender) {
            Some(sender) => sender,
            None => {
                return Ok(self.route_error_call(
                    BrokerRoute::Take,
                    "unauthorized",
                    "unauthorized",
                ));
            }
        };
        let (generation, client, client_cmd) = match parse_take_request(request) {
            Ok(parsed) => parsed,
            Err((kind, message)) => {
                return Ok(self.route_error_call(BrokerRoute::Take, kind, message));
            }
        };
        if generation != self.generation() {
            return Ok(self.route_error_call(
                BrokerRoute::Take,
                "generation-mismatch",
                "generation mismatch",
            ));
        }
        if self.phase_blocked() {
            return Ok(self.route_error_call(
                BrokerRoute::Take,
                super::KIND_LIFECYCLE_UNAVAILABLE,
                super::MSG_LIFECYCLE_UNAVAILABLE,
            ));
        }
        let key = (sender.clone(), client.clone(), client_cmd.to_string());
        if let Some(queued) = self.pending.iter().find(|queued| queued.key() == key) {
            let summary = BrokerCallSummary::new(
                BrokerRoute::Take,
                BrokerOutcome::Pending,
                self.generation_token.clone(),
            )
            .with_command_seq(queued.global_seq);
            return Ok(BrokerCall::new(
                take_pending_reply(self.generation()),
                summary,
            ));
        }
        if let Some(settled) = self.settled.remove(&key) {
            self.settled_order.retain(|k| k != &key);
            let summary = self.settlement_summary(&settled);
            let reply = take_settlement_reply(self.generation(), &settled);
            self.retire_settlement(key, settled);
            return Ok(BrokerCall::new(reply, summary));
        }
        if let Some(retired) = self.retired.get(&key) {
            let summary = self.settlement_summary(retired);
            return Ok(BrokerCall::new(
                take_settlement_reply(self.generation(), retired),
                summary,
            ));
        }
        let mark = self.highwater.get(&(sender, client)).copied().unwrap_or(0);
        if client_cmd <= mark {
            let summary = BrokerCallSummary::new(
                BrokerRoute::Take,
                BrokerOutcome::Duplicate,
                self.generation_token.clone(),
            );
            Ok(BrokerCall::new(
                take_duplicate_reply(self.generation()),
                summary,
            ))
        } else {
            Ok(self.route_error_call(BrokerRoute::Take, "unknown-command", "unknown command"))
        }
    }

    /// Typed metadata for one collected terminal settlement.
    fn settlement_summary(&self, settlement: &Settlement) -> BrokerCallSummary {
        let (outcome, reason) = match settlement {
            Settlement::Ready { .. } => (BrokerOutcome::Ready, None),
            Settlement::Failed { kind, .. } => {
                (BrokerOutcome::Failed, Some(BrokerReason::from_kind(kind)))
            }
        };
        let mut summary =
            BrokerCallSummary::new(BrokerRoute::Take, outcome, self.generation_token.clone())
                .with_command_seq(settlement.global_seq());
        summary.reason = reason;
        summary
    }
}

impl WorldBroker {
    /// Insert one terminal settlement under its sender-bound key. Bounded:
    /// oldest evicted entries are forgotten (duplicates report `duplicate`,
    /// never re-execute).
    fn insert_settlement(&mut self, key: (String, String, String), settlement: Settlement) {
        if !self.settled.contains_key(&key) {
            self.settled_order.push_back(key.clone());
        }
        self.settled.insert(key, settlement);
        while self.settled.len() > MAX_SETTLED_RESULTS {
            if let Some(oldest) = self.settled_order.pop_front() {
                self.settled.remove(&oldest);
            } else {
                break;
            }
        }
    }

    /// Move one collected settlement to the retired map, re-served verbatim
    /// on repeat takes so a lost take reply never loses the outcome.
    /// Bounded like the settled map.
    fn retire_settlement(&mut self, key: (String, String, String), settlement: Settlement) {
        if !self.retired.contains_key(&key) {
            self.retired_order.push_back(key.clone());
        }
        self.retired.insert(key, settlement);
        while self.retired.len() > MAX_SETTLED_RESULTS {
            if let Some(oldest) = self.retired_order.pop_front() {
                self.retired.remove(&oldest);
            } else {
                break;
            }
        }
    }

    /// Retire all per-client high-water marks and settled/retired results
    /// belonging to a proved-lost D-Bus unique sender. Already-filed pending
    /// commands remain in FIFO order so committed work still executes, while
    /// post-loss settlements are suppressed rather than published as orphans.
    pub fn retire_sender(&mut self, sender: &str) {
        let before = self.highwater.len();
        self.highwater.retain(|(s, _), _| s != sender);
        if self.highwater.len() == before {
            return;
        }
        self.settled.retain(|(s, _, _), _| s != sender);
        self.settled_order.retain(|(s, _, _)| s != sender);
        self.retired.retain(|(s, _, _), _| s != sender);
        self.retired_order.retain(|(s, _, _)| s != sender);
        for queued in &mut self.pending {
            if queued.sender == sender {
                queued.suppress_orphan_result = true;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn settled_and_retired_counts_for_sender(&self, sender: &str) -> (usize, usize) {
        let settled = self.settled.keys().filter(|(s, _, _)| s == sender).count();
        let retired = self.retired.keys().filter(|(s, _, _)| s == sender).count();
        (settled, retired)
    }

    #[cfg(test)]
    pub(crate) fn has_highwater_for_sender(&self, sender: &str) -> bool {
        self.highwater.keys().any(|(s, _)| s == sender)
    }
}
