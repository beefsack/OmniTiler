//! Sole world broker: one [`WorldEngine`], one service-owned sequencing namespace.
//!
//! The broker is the only [`WorldEngine`] owner on this bus. It mints one
//! core generation seed at construction (no broker incarnation), stamps
//! every capture with its own monotonic observation/request sequences and its
//! own [`std::time::Instant`] clock, and maps per-sender per-client command
//! identities onto one global command sequence. JavaScript never owns
//! counters: the capture envelope carries the generation, the
//! discovery-bound adapter id, a per-capture source correlation, and a native
//! invalidation watermark, all echoed back (bound) in every response so the
//! actuator can fence invalidations that landed during flight.
//!
//! Roles (enforced in [`crate::planner_service`], never here):
//!
//! - Capture/actuator: the single live selected trusted sender. `DescribeWorld` takes one
//!   broker capture envelope per call and returns one bound response. Native
//!   work rides the actuator response only; a queued external command drains
//!   into the next fresh capture, never into a stale or replayed one.
//!   External queue results stay requester-only on the take lane. The
//!   optional capture-local `inlineCommands` lane settles positionally in
//!   `inlineResults` on the capture reply itself and creates no queue entry,
//!   wake, requester result, or take-lane state.
//! - Query/presentation/command: any same-UID client. `QueueWorldCommand`
//!   files one command, `TakeCommandResult` collects its terminal outcome
//!   (re-readable while the bounded memory holds it, so a lost reply never
//!   loses the outcome), and `ReadWorldPresentation` reads the cached
//!   accepted presentation plus the current drop preview. One-shot lanes
//!   (result, transfers, effects, settlements, warp) and native write
//!   tokens (`frame_op`) never enter the presentation cache;
//!   only the renderer-only drop preview (paint `rect`, mover-home
//!   `sourceOut`/`sourceWs`, insertion-neighbor `win`; or null) rides
//!   alongside it so a renderer without take-lane authority can paint
//!   exactly what core published.
//!
//! Wire shapes (strict v4, no legacy compatibility route):
//!
//! ```text
//! discovery: connection-family messages dispatched by `type` through the
//!   connection router (see [`WorldBroker::discover_connection`]): `handshake`
//!   binds the single active producer capture lifetime, `settings` applies
//!   under its own revision rules without resetting. `adapter` is the sole
//!   adapter producer lifetime (the actuator's opaque incarnation), never a
//!   broker incarnation: replies echo it back with the serving generation,
//!   `ready=false`, and no applicable desired state. Every successful
//!   handshake clears all broker ancillary state (sequencing, replay, queue,
//!   result, presentation, watermark, gesture, wake), including the first
//!   handshake whose generation equals the construction seed, so no old
//!   capture can ever apply again.
//! capture:  {"v":4,"adapter":A,"gen":G,"source":S,"sourceSeq":Q,
//!            "nativeInvalid":"N","report":{...},
//!            "inlineCommands":[C,...]}
//!   `report` holds unversioned capture facts. The broker constructs the
//!   standalone v4 observation (see `tiler_protocol::world_protocol::decode_report_v4`
//!   for its required/optional keys, including `rendererInput` and `focusChanges`).
//!   A nested `v` or any broker stamp (`adapter`, `gen`, `obs`, `reqSeq`,
//!   `req`, `cmdSeq`, `command`, `monotonicMs`) refuses as `unknown-field`.
//!   `adapter` is the producer capture
//!   lifetime bound at discovery (undiscovered lifetimes refuse, and only
//!   one lifetime is ever bound); `gen` must equal the serving generation
//!   (stale generations refuse without applying). `source` is the
//!   per-capture correlation (JS shape `src-<counter36>-<rand36>`, opaque to
//!   the broker beyond the correlation alphabet); `sourceSeq` is the
//!   per-lifetime monotonic capture sequence (canonical decimal u64,
//!   1-based) the actuator minted alongside the source: transport only,
//!   never core sequencing. `nativeInvalid` is a canonical decimal u64 the
//!   actuator advances on any invalidating native input, including during an
//!   outstanding call; it must be monotonic per lifetime (regressions
//!   refuse). Redelivery of a remembered source replays byte-identically
//!   (never drains, never re-sequences); the same source with different
//!   bytes refuses as reused; any unremembered source at or below the
//!   per-lifetime floor refuses as stale, so evicted and older captures
//!   never re-dispatch forgotten facts into a newer queue. `inlineCommands`
//!   is optional: absent or `[]` leaves the reply bytes unchanged. Each
//!   entry is an existing v4 command object (never a queue envelope or
//!   producer counter), decoded strictly and checked with the same v4
//!   vocabulary/subject rules as a queued command before dispatch; that
//!   per-entry validation precedes capacity, so a mixed invalid+oversize
//!   lane names the structural fault. Only then does the parked FIFO plus
//!   inline array cap at 128 entries; exceeding it refuses the whole capture
//!   as `queue-full`. Any malformed or inadmissible entry refuses in-band
//!   without advancing the source floor, allocating command sequences,
//!   rotating, or draining the FIFO.
//! response: the core reply object extended with "source", "nativeInvalid"
//!   and "clock" (the broker dispatch-clock reading in milliseconds, the
//!   epoch raw attempt timestamps must fit). A nonempty capture-local batch
//!   adds positional "inlineResults" objects (`ready` with a typed result or
//!   null, `failed` with core kind and message, or `not-run`); there is no
//!   top-level "result" for them. Whole-capture refusals stay the bounded
//!   in-band error {"v":4,"outcome":"rejected","kind","message","gen"} extended with
//!   "source", "nativeInvalid" and "clock". Unknown envelopes bind source
//!   "" and watermark "0", which never match a real source. Every response
//!   stays within the reply cap, including the bound envelope and inline
//!   expansion, before the transition can commit.
//! queue:    {"v":4,"gen":G,"client":C,"clientCmd":"N","command":{...}}
//!   `gen` must equal the serving generation (stale generations refuse as
//!   generation-mismatch before any high-water or queue state is touched, so
//!   a delayed old-generation call can never file an old intent into the new
//!   world). `clientCmd` is a canonical decimal u64 advanced per client; at
//!   or below the per-sender per-client high-water it is a duplicate and
//!   never re-executes. The client namespace binds the authenticated D-Bus
//!   sender: one sender can neither take another's results nor move its
//!   high-water. Replies {"v":4,"outcome":"queued","gen","client",
//!   "clientCmd","globalCmd":"G"} (or "duplicate" with the same body).
//! take:     {"v":4,"gen":G,"client":C,"clientCmd":"N"}
//!   `gen` binds like the queue lane: stale generations refuse before any
//!   settlement or high-water access. Replies {"v":4,"outcome":"pending",
//!   "gen"} while queued or undispatched;
//!   {"v":4,"outcome":"ready","gen","globalCmd":"G","result":R|null} once the
//!   command dispatches (re-readable while remembered, never replaying
//!   effects); {"v":4,"outcome":"failed","gen","globalCmd":"G","kind",
//!   "message"} when the world rejected the dispatched command (truthful
//!   terminal settlement, never a null result masquerading as success);
//!   {"v":4,"outcome":"duplicate","gen"} when forgotten through bounded
//!   eviction (never re-executes); or an unknown-command rejection.
//! read:     {"v":4,"req":R}
//!   Replies {"v":4,"outcome":"presentation","gen","req","rev","obs",
//!   "coveredInstance","coveredInvalid","windows","presentation","preview"}
//!   from the last accepted capture, or
//!   a not-ready rejection before the first one. Window rows carry no
//!   frame_op tokens or automatic-clear state targets; `presentation` carries
//!   only `foreground`, `border`, and `underlay`. `preview` is the
//!   renderer-only drop preview (paint `rect`, mover-home `sourceOut`/
//!   `sourceWs`, insertion-neighbor `win`) when the cached reply carried a
//!   drop preview, else null; every one-shot lane stays excluded.
//! ```
//!
//! Dispatch rules. A syntactically invalid capture (envelope or commandless
//! report) rejects without touching the engine or the queue, so a bad
//! capture never retires a good queued command. A syntactically valid
//! capture snapshots the whole parked FIFO, appends the capture-local inline
//! array in input order, and drains the combined batch inside ONE
//! capture/run/publication: native observations incorporate once, every
//! command executes in order over post-previous-command state, and each
//! external command settles individually (`ready` with its encoded result,
//! or `failed` with the core kind/message) while inline entries settle
//! positionally in `inlineResults` (a semantic refusal affects only its own
//! entry). An all-capture refusal adopts nothing and settles nothing, so the
//! external batch reparks for the next capture while inline work is never
//! retained; pre-ready bootstraps repark the external batch and return
//! `not-run` for every inline entry, and defensive duplicate/consumed
//! verdicts repark the same way. Rejected outcomes bind for their source exactly
//! like any other outcome but never touches the presentation cache (last
//! accepted projection only), so a failed drain can never wedge or poison
//! the cached full reply. Raw attempt timestamps (`attemptMs` in
//! frame/member/view/clear attempts) ride the foreign adapter epoch: the
//! broker refuses any stamp above the dispatch clock and publishes that
//! clock in every capture response for the next attempts. Redeliveries of
//! remembered sources replay the exact bound outcome (accepted or in-band
//! rejection); forgotten sequences refuse as stale and never re-dispatch.
//!
//! Wake signal (best-effort, emitted by the service layer, never here):
//! `WorldWake(gen, rev, kind)` with kind `presentation-updated` after an
//! accepted capture or `command-queued` after a new queue entry. The
//! compositor scripting surface cannot hear signals, so the actuator additionally
//! holds one long-lived `WaitWorldWake` call per generation: the service
//! parks it while idle and completes it when queued work can drain. The
//! wait route never executes native work or engine logic; the follow-up
//! capture does that.
//!
//! Wait wire (strict v4, same auth as capture/discover: same-UID plus the
//! live selected trusted owner plus the bound producer lifetime and generation;
//! generation binds before lifetime, so a stale generation refuses first):
//! wait:     {"v":4,"gen":G,"adapter":A,"nonce":N,"cursor":"C"}
//!   `adapter` is the discovery-bound producer lifetime, `nonce` the
//!   waiter correlation fencing stale completions, `cursor` the last
//!   delivered wake cursor ("0" before the first wake), all canonical.
//!   Immediate `{"v":4,"outcome":"wake","gen":G,"cursor":"E"}` when the
//!   broker event epoch `E` advanced past `cursor` AND a command is
//!   pending; otherwise the single bounded server waiter parks (new
//!   waiters supersede parked ones, rotations drop them). Epoch `E`
//!   advances only on a newly queued command or an actual head drain
//!   (never on exact-capture replay, malformed captures, or
//!   rejected/no-drain captures), and the reply cursor only advances on a
//!   delivered wake, so a lease `{"v":4,"outcome":"lease","gen":G,
//!   "cursor":"C"}` (idle server lease, cursor unchanged) or a lost reply
//!   re-armed with the old cursor can never skip unseen work.
//!   `{"v":4,"outcome":"superseded","gen":G}` answers a replaced waiter.
//!
//! Native facts ride normalized (Stage 4): the inner `report` already carries
//! projected v4 facts through the strict v4 codec (including `rendererInput`,
//! with `views` refused); there is no runtime raw KWin window normalization
//! here. Window rows carry normalized native facts, never adapter verdicts:
//! retired membership verdict keys hold the identifiable row fail-closed.
//! The broker retains only the capture-only gesture lane (folded to the core
//! ingress lane on a staged map that installs with the accepted reply) and
//! the `nativeInvalidWitness` causal lane (validated and stripped before the
//! strict core decode); both strip before decode, and absent keys pass
//! through.
//!
//! Bounds: 128 external queued commands (`queue-full` past that), with any
//! one capture's parked-plus-inline batch also capped at 128 entries
//! (`queue-full` refuses the whole capture); 1024 settled plus
//! 1024 retired terminal results with oldest-first eviction (duplicates of
//! evicted entries report `duplicate` with no result and never re-execute),
//! 1024 command clients per sender (`queue-full` past that rather than
//! forgetting a high-water and risking re-execution), 1024 remembered
//! per-source bound capture outcomes with oldest-first eviction (evicted
//! sources lose replay and refuse as stale through the sequence floor,
//! never re-dispatch).
//!
//! Reconnect limitation: client namespaces bind the authenticated D-Bus
//! unique-name sender, which changes on reconnect. A reconnected issuer must
//! re-establish (re-discover, fresh client namespace): commands queued under
//! the old sender still drain exactly once, but results settled under the old
//! sender are uncollectible from the new one. A reconnected ACTUATOR
//! re-discovers under a fresh producer lifetime, which rotates the broker
//! exactly like poison or counter exhaustion below: the actuator re-observes
//! from rev 0 and issuers re-establish after observing the new generation in
//! any reply. Poison or counter exhaustion mints a fresh generation and
//! drops queued/settled command state, the lifetime binding, the sequence
//! floor, watermarks, and remembered sources; issuers re-establish after
//! re-discovery with fresh per-client command ids.
//!
//! Stage 3 timestamp transport (specified here, implemented there): raw
//! attempt `attemptMs` values MUST be broker-epoch milliseconds learned from
//! the last capture response `clock` field (0 means unreported epoch and
//! never suppresses). After strict decode, one typed pass over
//! `&mut decoded.report` retains `attempt_ms <= clock` in place for `frame`
//! (`Some`), `member`, `view`, `state`, and `creation` (skipping null frame
//! `attempt_ms`, `attempt_id`, and unstamped `visibility`): timestamps at or
//! below the clock pass through to core unchanged, while identifiable
//! future-stamped rows are ignored as evidence (cannot settle) so valid
//! siblings still apply. Already-held codec rows and their residuals remain
//! untouched. The broker-owned decoded report is transient for local dispatch
//! only: exact replay and `source-reused` detection compare the original
//! envelope bytes before decode, and each fresh source receives a fresh
//! broker `reqSeq`, so ignoring clock-invalid rows never mutates raw capture
//! bytes or conflates distinct requests. The broker never adjusts,
//! interpolates, or manufactures attempt evidence: unknown stays unknown,
//! and no synthetic stamp ever proves native completion or arrival.

mod capture;
mod command;
mod diagnostics;
mod discovery;
mod lifecycle;
mod presentation;
mod state;
mod summary;
mod wake;
mod wire;

pub use capture::{CoverWitness, normalize_invalidation_witness};
pub use diagnostics::{WORLD_SUMMARY_SCHEMA_VERSION, empty_world_summary};
pub use state::{
    BROKER_VERSION, BrokerError, MAX_COMMAND_CLIENTS, MAX_PENDING_COMMANDS,
    MAX_REMEMBERED_RESPONSE_BYTES, MAX_REMEMBERED_SOURCES, MAX_SETTLED_RESULTS, is_canonical_u64,
};
pub use summary::{
    BrokerCall, BrokerCallSummary, BrokerOutcome, BrokerReason, BrokerRoute, BrokerSignal,
    BrokerSignalKind,
};
pub use wire::parse_wait_request;

pub(crate) use wake::BrokerWaiter;

pub(super) use lifecycle::{
    KIND_LIFECYCLE_UNAVAILABLE, KIND_RESUME_PROOF_FAILED, MSG_LIFECYCLE_UNAVAILABLE,
    MSG_RESUME_PROOF_FAILED,
};

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Instant;

use tiler_protocol::world_protocol::WorldEngine;
use tiler_protocol::world_reply_write::CachedProjectionV4;

use crate::broker_log::BrokerLog;
use crate::host::Host;
use crate::host::kde::GestureLane;

use diagnostics::DiagnosticsInput;
use state::{BrokerPresentationMeta, QueuedCommand, RememberedResponse, Settlement};

/// Sole world broker. Not Clone: exactly one lives behind the service lock.
#[derive(Debug)]
pub struct WorldBroker {
    engine: WorldEngine,
    log: BrokerLog,
    /// One broker-owned generation handle per lifetime. Every call summary
    /// clones this handle instead of allocating a fresh string.
    generation_token: Arc<str>,
    clock_base: Instant,
    next_observation_seq: u64,
    next_request_seq: u64,
    next_command_seq: u64,
    pending: VecDeque<QueuedCommand>,
    /// Per-sender per-client command high-water. Namespaces bind the
    /// authenticated D-Bus unique-name sender: one sender can neither move
    /// another's high-water nor take its results.
    highwater: HashMap<(String, String), u64>,
    settled: HashMap<(String, String, String), Settlement>,
    settled_order: VecDeque<(String, String, String)>,
    /// Collected terminal settlements, re-served verbatim so a lost take
    /// reply never loses the outcome. Bounded like `settled`.
    retired: HashMap<(String, String, String), Settlement>,
    retired_order: VecDeque<(String, String, String)>,
    /// Cached renderer read body: window rows without write tokens, paint
    /// descriptors, and the trimmed preview. Never the full reply.
    presentation: Option<CachedProjectionV4>,
    /// Exact revision/observation metadata for `presentation`, installed and
    /// cleared in lockstep so the read route never reparses the cached body.
    presentation_meta: Option<BrokerPresentationMeta>,
    /// Compact accepted-world retention consumed by the read-only
    /// diagnostics summary. Empty before readiness; replaced only by an
    /// accepted ready capture and cleared by reset/rotation. No maps, sorts,
    /// aliases, or JSON exist until the control read asks.
    diagnostics_input: Option<DiagnosticsInput>,
    /// Control-read cache for the exact JSON built from `diagnostics_input`.
    /// Invalidated whenever the input is replaced or cleared.
    diagnostics_json: Option<String>,
    /// Causal coverage of the cached projection: the native-invalidation
    /// witness (source instance plus counter) the accepted capture
    /// covered, or `None` when the capture carried no proof (missing
    /// proof yields no drawable coverage, never guessed truth). Always
    /// set, cleared, and rotated in lockstep with `presentation`.
    presentation_covered: Option<CoverWitness>,
    /// Single active producer capture lifetime bound at discovery. Captures
    /// from any other lifetime refuse, so old actuator lifetimes can never
    /// apply after a new one binds (never an ever-growing set of valid old
    /// adapters).
    capture_lifetime: Option<String>,
    /// Highest dispatched per-capture source sequence this lifetime. Only a
    /// sequence past the floor dispatches; older or evicted (forgotten)
    /// sources refuse as stale and never re-dispatch.
    source_floor: u64,
    #[cfg(test)]
    test_reply_fault: Option<fn(&mut tiler_core::world_report::WorldReplyV4)>,
    /// Per-sender native invalidation high-water. Regressions refuse.
    watermarks: HashMap<String, u64>,
    /// Selected host, preserved across rotation. Gates the KDE-only gesture
    /// capture lane; other hosts never enter it.
    host: Host,
    /// Broker-owned gesture identity map (one broker generation): raw
    /// native snapshots fold to core ingress ids here before stamping.
    /// Rotation replaces the whole broker, so the map resets with the
    /// engine.
    gesture_lane: GestureLane,
    /// Per-source bound capture outcomes keyed by exact envelope bytes
    /// (accepted bound replies and bound in-band rejections alike), with
    /// oldest-first eviction. Byte-identical redelivery of a remembered
    /// source replays exactly; the same source with different bytes refuses
    /// as reused.
    responses: HashMap<String, RememberedResponse>,
    response_order: VecDeque<String>,
    response_bytes: usize,
    /// Broker-owned wake event epoch (the server wake cursor): advances on
    /// a newly queued command and on an actual head drain only, never on
    /// exact-capture replay or on rejected/no-drain captures. Scoped to the
    /// generation/lifetime: rotation replaces the whole broker.
    wake_epoch: u64,
    /// Single bounded parked server waiter: the outstanding `WaitWorldWake`
    /// correlation, its last delivered cursor, and its waker. New waiters
    /// supersede parked ones (the old waker fires with a superseded
    /// answer); rotations drop the slot with the broker.
    waiter: Option<BrokerWaiter>,
    /// Delivered-but-uncollected wake reply keyed by waiter nonce. The
    /// parked task collects exactly its own nonce; a lease expiry never
    /// creates one, so a lost wake reply re-uses the old cursor.
    wait_ready: Option<(String, BrokerCall)>,
    #[cfg(test)]
    max_reply_bytes_override: Option<usize>,
}

#[cfg(test)]
mod tests;
