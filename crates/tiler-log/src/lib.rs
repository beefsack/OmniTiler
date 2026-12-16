#![forbid(unsafe_code)]
//! Shared, std-only structured logging for OmniTiler hosts.
//!
//! The crate has four responsibilities:
//!
//! - [`format`](format): closed component/event/key vocabularies, ASCII
//!   percent-escaped single-line values, pure-`std` UTC timestamps, and the
//!   4096-byte line cap. Public types are re-exported at the crate root.
//! - [`logger`](logger): a bounded drop-oldest ring, a zero-idle-wakeup writer
//!   thread, 2 x 5 MiB rotation, live atomic levels, and fail-open file
//!   handling. Create exactly one owning [`Logger`] per stream path and clone
//!   it for producers; two independent writers on one path defeat the byte
//!   accounting. Existing oversized/unowned files are rotated intact, never
//!   copied or truncated. Public logging types are re-exported at the crate
//!   root.
//! - [`panic_hook`]: the separate lock-free panic lane (bounded `panic.log`,
//!   closed panic vocabulary). It never touches the ring mutex.
//! - [`scrub`]: the deterministic diagnostics-export scrubber.
//!
//! Hot callers check the level, lazily format one bounded line, and enqueue it;
//! they never perform file I/O. OS hook callbacks must not call the logger at
//! all: they update atomics and the owner thread emits a batch off-callback.
//! The panic lane and exporter scrubber are intentionally independent of the
//! ring so a crash or a busy writer cannot lose their evidence.
//!
//! This crate contains no level environment/CLI integration, timers, platform
//! exporters, or network code; hosts choose a [`Stream`] and own that policy.

mod format;
mod logger;

pub mod panic_hook;
pub mod scrub;

pub use format::{Component, Event, Field, FieldKey, LINE_CAP_BYTES, Level};
pub use logger::{
    FILE_CAP_BYTES, Logger, LoggerHandle, RAW_FILE_CAP_BYTES, RAW_LINE_CAP_BYTES, RING_CAPACITY,
    RawWriter, RawWriterHandle, Stream, default_log_dir,
};
