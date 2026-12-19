//! Shared daemon control-plane contract and v1 JSON-lines codec.
//!
//! The eight logical operations mirror the Linux `com.omnitiler.Planner1`
//! methods and are carried on Windows/macOS as one UTF-8 JSON object per
//! LF-terminated line ([`MAX_CONTROL_LINE_BYTES`] payload bytes at most,
//! excluding LF). See `docs/porting/settings-control-plane.md`. On Linux
//! the `dbus_client` module provides the session-bus D-Bus client for
//! the same operations; elsewhere transport adapters own peer identity,
//! connection handling, and routing replies/errors/events.
//!
//! Wire parsing is one strict, internally tagged `serde` enum per frame
//! kind, with `deny_unknown_fields`; there is no `serde_json::Value`
//! pre-parse, no flattening, and no untagged fallback, so duplicate fields
//! are rejected by the typed shapes themselves. A minimal envelope probe
//! runs only after a typed parse has already failed, and only decides
//! whether the line is `invalid-argument` (echo the carried id), an
//! unsupported version, or a line that must close the connection.

mod client;
mod codec;
#[cfg(target_os = "linux")]
mod dbus_client;
mod error;
mod frames;
mod health;
mod keys;
mod serde_support;
#[cfg(test)]
mod test_support;

use std::error::Error as StdError;
use std::fmt;
use std::marker::PhantomData;
use std::num::{NonZeroU32, NonZeroU64};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, Visitor},
};
use tiler_core::workspace_scope::{WorkspaceMode, mode_token};

use crate::diagnostics::ActiveLogLevel;

pub use client::*;
pub use codec::*;
#[cfg(target_os = "linux")]
pub use dbus_client::*;
pub use error::*;
pub use frames::*;
pub use health::*;
pub use keys::*;
use serde_support::*;

/// Wire protocol version carried by every frame.
pub const CONTROL_PROTOCOL_VERSION: u32 = 1;

/// Maximum payload bytes in one LF-terminated line, excluding the LF.
pub const MAX_CONTROL_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Smallest accepted capture-pause TTL.
pub const MIN_CAPTURE_PAUSE_TTL_MS: u32 = 1;

/// Largest accepted capture-pause TTL.
pub const MAX_CAPTURE_PAUSE_TTL_MS: u32 = 10_000;
